package com.workdive.overlay.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.os.Build
import android.os.IBinder
import android.os.SystemClock
import com.workdive.overlay.MainActivity
import com.workdive.overlay.OverlayLog
import com.workdive.overlay.R
import com.workdive.overlay.agent.AgentSession
import com.workdive.overlay.agent.FrameHistory
import com.workdive.overlay.agent.OperatorSignals
import com.workdive.overlay.agent.PhoneAgent
import com.workdive.overlay.agent.TurnControl
import com.workdive.overlay.capture.Geometry
import com.workdive.overlay.input.WorkDiveAccessibilityService
import com.workdive.overlay.model.CostLedger
import com.workdive.overlay.model.ModelConfigStore
import com.workdive.overlay.model.SessionLogStore
import com.workdive.overlay.voice.VoiceInput
import com.workdive.overlay.voice.VoicePhrase
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Foreground service running one agent session: listens for the voice instruction,
 * then in a coroutine drives the configured OpenAI-compatible model. Frames come
 * from the accessibility service's takeScreenshot(), so no screen-share consent
 * dialog or projection token is needed.
 */
class AgentService : Service() {
    companion object {
        const val ACTION_START = "com.workdive.overlay.agent.START"
        const val ACTION_STOP = "com.workdive.overlay.agent.STOP"
        const val ACTION_RESUME = "com.workdive.overlay.agent.RESUME"
        const val EXTRA_TEXT = "text"
        const val EXTRA_VOICE = "voice"
        private const val CHANNEL_ID = "workdive_agent"
        private const val NOTIF_ID = 2001

        @Volatile
        var instance: AgentService? = null
            private set

        fun start(context: Context, text: String?, voice: Boolean) {
            val i = Intent(context, AgentService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_TEXT, text)
                putExtra(EXTRA_VOICE, voice)
            }
            context.startForegroundService(i)
        }

        fun stop(context: Context) {
            context.startService(Intent(context, AgentService::class.java).apply { action = ACTION_STOP })
        }

        /** Continue a paused turn from the notification or the home screen. */
        fun resume(context: Context) {
            TurnControl.resume()
            context.startService(Intent(context, AgentService::class.java).apply { action = ACTION_RESUME })
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var capture: ScreenCapture? = null
    private var job: Job? = null
    /** Kept for the whole session so `look_back` can see frames from earlier turns too. */
    private val frames = FrameHistory()
    /** Notification text while paused, restored when the turn resumes. */
    @Volatile
    private var lastStatus: String = ""

    private val phaseListener: (TurnControl.Phase, String) -> Unit = { phase, reason ->
        if (phase == TurnControl.Phase.PAUSED) {
            notifyPaused(reason)
        } else {
            notifyStatus(lastStatus.ifBlank { "正在执行" })
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        TurnControl.listener = phaseListener
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_ID, "语音控制", NotificationManager.IMPORTANCE_LOW),
        )
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopEverything("用户停止")
                return START_NOT_STICKY
            }
            ACTION_RESUME -> {
                TurnControl.resume()
                return START_NOT_STICKY
            }
            ACTION_START -> {
                val voice = intent.getBooleanExtra(EXTRA_VOICE, false)
                TurnControl.reset()
                OperatorSignals.reset()
                val promoted = runCatching {
                    startForeground(
                        NOTIF_ID,
                        buildNotification("准备中…"),
                        android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE,
                    )
                }
                if (promoted.isFailure) {
                    OverlayLog.w("AgentService: startForeground failed, falling back")
                    runCatching { startForeground(NOTIF_ID, buildNotification("准备中…")) }
                }
                val text = intent.getStringExtra(EXTRA_TEXT)
                begin(text, voice)
            }
            else -> stopSelf()
        }
        return START_NOT_STICKY
    }

    private fun begin(text: String?, voice: Boolean) {
        job?.cancel()
        capture?.stop()
        val cap = ScreenCapture(this)
        if (!cap.start()) {
            AgentSession.fail("操作助手未开启，请先开启无障碍服务", "")
            stopSelf()
            return
        }
        capture = cap
        job = scope.launch {
            try {
                val config = ModelConfigStore.load(this@AgentService)
                OverlayLog.lastRedactedSecret = config.apiKey.takeIf { it.length >= 12 }
                OverlayLog.i("agent start model=${config.model} endpoint=${config.endpoint} voice=$voice")
                val instruction = if (text.isNullOrBlank()) {
                    if (voice) listenLocally() else ""
                } else text.trim().also { AgentSession.heard(it) }
                if (instruction.isNullOrBlank()) {
                    val why = voiceError.ifBlank { "没有识别到语音" }
                    OverlayLog.w("voice failed: $why")
                    AgentSession.fail("$why，请改用下方文字输入", config.model)
                    stopSelf()
                    return@launch
                }
                // Remember what the operator said, tagged 文字 or 语音, for the
                // 会话记录 page. The store is the file-backed session log.
                SessionLogStore(java.io.File(filesDir, SessionLogStore.FILE_NAME))
                    .record(voice, instruction, System.currentTimeMillis())
                // Local control words never reach the model: "停" halts at once,
                // "取消" ends this turn without asking anything.
                when (VoicePhrase.control(instruction)) {
                    VoicePhrase.Control.STOP -> {
                        OverlayLog.i("agent stop: spoken stop word")
                        AgentSession.idle(config.model)
                        notifyStatus("已停止")
                        // A short pause keeps the stop legible on the home screen.
                        delay(400)
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        stopSelf()
                        return@launch
                    }
                    VoicePhrase.Control.CANCEL -> {
                        OverlayLog.i("agent stop: spoken cancel word")
                        AgentSession.idle(config.model)
                        notifyStatus("已取消")
                        delay(400)
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        stopSelf()
                        return@launch
                    }
                    VoicePhrase.Control.NONE -> {}
                }
                // Text in a shared log is a privacy leak: record only its length.
                OverlayLog.i("agent instruction: ${instruction.length} chars")
                AgentSession.heard(instruction)
                // Default install ships the DeepSeek official endpoint with an empty key:
                // stop early with a clear instruction instead of sending an unauthenticated call.
                if (config.apiKey.isBlank()) {
                    AgentSession.fail("模型 API 密钥为空：请到「设置 → 模型配置」填写 DeepSeek API 密钥", config.model)
                    stopSelf()
                    return@launch
                }
                // Our own UI is what the model would see first (we just listened on it), and it
                // carries a Stop button. Leave it before the loop so the model starts from the
                // phone's own home screen instead of being refused every action.
                if (foregroundIsSelf()) {
                    runCatching { WorkDiveAccessibilityService.instance?.globalHome() }
                    delay(600)
                    OverlayLog.i("agent: returned to home before acting")
                }
                AgentSession.prepare(config.model)
                AgentSession.start(config.model, 8)
                lastStatus = "正在执行：${instruction.take(24)}"
                notifyStatus(lastStatus)
                // Operator actions (touch/keys/screen-off/coming back) may pause this turn.
                OperatorSignals.sessionActive = { AgentSession.state.value.running }
                OperatorSignals.listener = { reason -> OverlayLog.i("agent paused: $reason") }
                val backend = WorkDiveAccessibilityService.instance
                val ledger = CostLedger(java.io.File(java.io.File(filesDir, CostLedger.DIR_NAME), CostLedger.FILE_NAME))
                val prefs = getSharedPreferences("workdive_prefs", MODE_PRIVATE)
                val agent = PhoneAgent(
                    config = config,
                    proxyUrl = prefs.getString("http_proxy", ""),
                    screenshot = { capture?.capture() },
                    backend = { WorkDiveAccessibilityService.instance },
                    geometry = { Geometry.current(this@AgentService) },
                    appLauncher = { app -> com.workdive.overlay.input.AppLauncher.launch(this@AgentService, app) },
                    maxSteps = 12,
                    onStep = { step, status ->
                        AgentSession.step(step, status)
                        lastStatus = status
                        if (TurnControl.phase.value == TurnControl.Phase.RUNNING) notifyStatus(status)
                    },
                    selfPackage = packageName,
                    frames = frames,
                    // Cumulative assistant text of the reply being streamed ("" at a new call).
                    onStream = { text -> AgentSession.stream(text) },
                    listen = { listenForWait() },
                    ledger = ledger,
                    dailyLimitMicroUsd = prefs.getLong("max_daily_micro_usd", 0L).takeIf { it > 0L },
                    totalLimitMicroUsd = prefs.getLong("max_total_micro_usd", 0L).takeIf { it > 0L },
                )
                if (backend == null) {
                    if (WorkDiveAccessibilityService.isEnabledInSettings(this@AgentService)) {
                        // Wait briefly for the system to (re)bind the enabled service.
                        var waited = 0
                        while (WorkDiveAccessibilityService.instance == null && waited < 3000) {
                            delay(150)
                            waited += 150
                        }
                    }
                    if (WorkDiveAccessibilityService.instance == null) {
                        AgentSession.fail("操作助手未开启，请开启无障碍服务", config.model)
                        stopSelf()
                        return@launch
                    }
                }
                val result = withContext(Dispatchers.IO) { agent.run(instruction) }
                OperatorSignals.sessionActive = { false }
                TurnControl.resume()
                AgentSession.finish(result, config.model)
                notifyStatus("已完成")
                delay(1200)
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                OverlayLog.e("agent failed", e)
                OperatorSignals.sessionActive = { false }
                TurnControl.resume()
                AgentSession.fail(friendly(e), "")
                notifyStatus("已中断")
                delay(1500)
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
        }
    }

    /** True when our own activity is the one on screen. */
    private fun foregroundIsSelf(): Boolean =
        (WorkDiveAccessibilityService.instance?.rootInActiveWindow?.packageName?.toString()) == packageName

    private fun friendly(e: Exception): String {
        val msg = e.message.orEmpty()
        return when {
            msg.contains("401") -> "API 密钥无效，请在设置中检查"
            msg.contains("403") -> "API 密钥无权限或已受限"
            msg.contains("404") -> "接口地址或模型不存在，请检查设置"
            msg.contains("429") -> "请求过于频繁或额度不足，请稍后重试"
            msg.contains("timeout", true) || msg.contains("timed out", true) -> "请求超时，请检查网络"
            msg.contains("Unable to resolve host", true) || msg.contains("Failed to connect") -> "网络不可用，请检查网络或代理"
            else -> "执行失败：${msg.take(80)}"
        }
    }

    /** Why the last voice attempt produced nothing; shown instead of a silent no-op. */
    @Volatile
    private var voiceError: String = ""

    /**
     * On-device recognition (sherpa-onnx). Unlike the system SpeechRecognizer this needs no
     * vendor assistant, so it also works on ROMs where third-party ASR is refused.
     */
    private suspend fun listenLocally(): String? {
        voiceError = ""
        AgentSession.listening("请说出你的指令…")
        notifyStatus("正在听…")
        // SenseVoice is non-streaming, but VoiceInput decodes a sliding tail window while the
        // user is still talking, so the home page shows interim text within a few hundred ms.
        val result = runCatching {
            VoiceInput.listen(
                this,
                onLevel = { AgentSession.level(it) },
                onRecording = {
                    AgentSession.listening("请说出你的指令…")
                    notifyStatus("正在听…")
                },
                onPartial = { text ->
                    AgentSession.transcript(text)
                    notifyStatus("正在识别：${text.take(20)}")
                },
            )
        }.getOrElse { e ->
            OverlayLog.w("voice listen failed: ${e.javaClass.simpleName}")
            VoiceInput.Result(null, "录音失败（${e.javaClass.simpleName}）")
        }
        return result.text.also { text ->
            voiceError = result.reason.orEmpty()
            // The transcript is the rawest user content: log only its length.
            if (text != null) OverlayLog.i("voice heard: ${text.length} chars")
            else OverlayLog.w("voice: ${voiceError}")
        }
    }

    /** Save the newest frame for the in-app diagnostics page. */
    fun saveSnapshot() {
        scope.launch(Dispatchers.IO) { ScreenCapture.saveSnapshot(this@AgentService) }
    }

    private fun stopEverything(reason: String) {
        OverlayLog.i("agent stop: $reason")
        OperatorSignals.sessionActive = { false }
        TurnControl.resume()
        job?.cancel()
        job = null
        capture?.stop()
        capture = null
        frames.clear()
        if (AgentSession.state.value.running) AgentSession.idle()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        OperatorSignals.sessionActive = { false }
        if (TurnControl.listener === phaseListener) TurnControl.listener = null
        job?.cancel()
        capture?.stop()
        capture = null
        frames.clear()
        if (instance === this) instance = null
        scope.cancel()
        super.onDestroy()
        // Re-arm the always-on wake listener once the turn (and its command
        // window) is over and the microphone is free again.
        WakeService.resumeIfArmed(applicationContext)
    }

    private fun notifyStatus(text: String) {
        lastStatus = text
        runCatching {
            getSystemService(NotificationManager::class.java).notify(NOTIF_ID, buildNotification(text, paused = false))
        }
    }

    private fun notifyPaused(reason: String) {
        runCatching {
            getSystemService(NotificationManager::class.java).notify(
                NOTIF_ID, buildNotification("已暂停（$reason）", paused = true),
            )
        }
    }

    private fun buildNotification(text: String, paused: Boolean = false): Notification {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val open = PendingIntent.getActivity(this, 0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP), flags)
        val stop = PendingIntent.getService(this, 1,
            Intent(this, AgentService::class.java).setAction(ACTION_STOP), flags)
        val builder = Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("WorkDive · $text")
            .setContentText(if (paused) "点「继续」接着执行，或「停止」结束" else "正在按指令操作手机")
            .setSmallIcon(R.drawable.mark)
            .setOngoing(true)
            .setColor(Color.BLACK)
            .setContentIntent(open)
            .setOnlyAlertOnce(true)
            .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        if (paused) {
            val resume = PendingIntent.getService(this, 2,
                Intent(this, AgentService::class.java).setAction(ACTION_RESUME), flags)
            builder.addAction(Notification.Action.Builder(null, "继续", resume).build())
        }
        builder.addAction(Notification.Action.Builder(null, "停止", stop).build())
        return builder.build()
    }

    /**
     * Mid-turn `wait for user`: listen for the next short utterance without touching the
     * session status; null when the microphone or the local model is not available.
     */
    private suspend fun listenForWait(): String? {
        if (!VoiceInput.hasMicPermission(this)) return null
        if (!com.workdive.overlay.voice.LocalAsr.isReady(this) &&
            !com.workdive.overlay.voice.LocalAsr.isLoaded()) return null
        return runCatching {
            VoiceInput.listen(
                this,
                onLevel = { },
                onRecording = {},
                onPartial = {},
            ).text
        }.getOrNull()
    }
}
