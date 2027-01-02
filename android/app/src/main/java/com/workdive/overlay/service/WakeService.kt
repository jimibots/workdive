package com.workdive.overlay.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import android.os.IBinder
import com.workdive.overlay.MainActivity
import com.workdive.overlay.OverlayLog
import com.workdive.overlay.R
import com.workdive.overlay.agent.AgentSession
import com.workdive.overlay.voice.KeywordGate
import com.workdive.overlay.voice.VoiceInput
import com.workdive.overlay.voice.WakePrefs
import com.workdive.overlay.voice.WakeState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Always-on acoustic wake listener.
 *
 * Runs as a foreground service (`foregroundServiceType="microphone"`) while the
 * agent is idle and the user has armed a wake word. The microphone only feeds
 * the on-device keyword spotter: audio is never transcribed, uploaded or
 * written to disk. A hit shows a notification ("在听…") and starts
 * [AgentService], which records the actual instruction once.
 *
 * The spotter and the agent never hold the microphone at the same time: the
 * service stops itself before starting [AgentService], and [AgentService] asks
 * [WakeService.onTurnFinished] to reopen the listener when the turn settles.
 */
class WakeService : Service() {
    companion object {
        /** Recognition rate shared with the SenseVoice capture path (16 kHz). */
        private const val SAMPLE_RATE = 16_000
        const val ACTION_WAKE_ON = "com.workdive.overlay.wake.ON"
        const val ACTION_WAKE_OFF = "com.workdive.overlay.wake.OFF"
        private const val CHANNEL_ID = "workdive_wake"
        private const val NOTIF_ID = 2002
        private const val READ_POINTS = 2048

        @Volatile
        var instance: WakeService? = null
            private set

        /** Start (or refresh) the armed listener; no-op when the word is unknown. */
        fun start(context: Context) {
            // Voice wake-up is paused in this release: never arm the listener.
            if (WakePrefs.PAUSED) return
            val prefs = WakePrefs.load(context)
            if (!prefs.enabled || !VoiceInput.hasMicPermission(context)) return
            val intent = Intent(context, WakeService::class.java).apply { action = ACTION_WAKE_ON }
            runCatching { context.startForegroundService(intent) }
        }

        fun stop(context: Context) {
            runCatching { context.stopService(Intent(context, WakeService::class.java)) }
        }

        /**
         * Re-arm after a turn or an app action: only when the user's switch
         * is on, the microphone is granted, the agent is not running, and a
         * command window is not already open.
         */
        fun resumeIfArmed(context: Context) {
            if (WakePrefs.PAUSED) return
            val prefs = WakePrefs.load(context)
            if (!prefs.enabled || !VoiceInput.hasMicPermission(context)) return
            if (AgentSession.state.value.running) return
            start(context)
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var job: Job? = null
    @Volatile
    private var record: AudioRecord? = null
    /// True once a hit handed the microphone to AgentService, so onDestroy
    /// leaves the "listening" state for the agent to own.
    @Volatile
    private var handedOff = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(CHANNEL_ID, "语音唤醒", NotificationManager.IMPORTANCE_LOW),
        )
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_WAKE_OFF -> {
                stopListening()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_WAKE_ON -> {
                // A running turn owns the microphone; the agent will call
                // resumeIfArmed once it settles.
                if (AgentSession.state.value.running) {
                    stopSelf()
                    return START_NOT_STICKY
                }
                startForeground(NOTIF_ID, buildNotification("待唤醒：${WakeState.firstWord}"))
                listen()
            }
            else -> stopSelf()
        }
        return START_STICKY
    }

    private fun listen() {
        if (job?.isActive == true) return
        val prefs = WakePrefs.load(this)
        WakeState.armedWords = listOf(prefs.word)
        WakeState.threshold = prefs.threshold
        WakeState.setArmed(true)
        job = scope.launch {
            val gate = withContext(Dispatchers.IO) {
                KeywordGate.open(this@WakeService, listOf(prefs.word), prefs.threshold)
            }
            if (gate == null) {
                OverlayLog.w("wake: keyword gate unavailable")
                notice("语音唤醒不可用")
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return@launch
            }
            try {
                runLoop(gate)
            } finally {
                gate.release()
                WakeState.setArmed(false)
            }
        }
    }

    /** Record loop on IO; returns on hit, on stop, or when the mic fails. */
    private suspend fun runLoop(gate: KeywordGate) {
        withContext(Dispatchers.IO) {
            val minBuffer = AudioRecord.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            val bufferSize = maxOf(minBuffer, READ_POINTS * 2 * 4)
            val record = runCatching {
                AudioRecord(
                    MediaRecorder.AudioSource.VOICE_RECOGNITION,
                    SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    bufferSize,
                )
            }.getOrNull()
            if (record == null || record.state != AudioRecord.STATE_INITIALIZED) {
                runCatching { record?.release() }
                OverlayLog.w("wake: cannot open microphone")
                notice("无法打开麦克风")
                return@withContext
            }
            this@WakeService.record = record
            OverlayLog.i("wake: listening for ${WakeState.firstWord}")
            val pcm = ShortArray(READ_POINTS)
            try {
                record.startRecording()
                while (isActive && !AgentSession.state.value.running) {
                    val read = record.read(pcm, 0, pcm.size)
                    if (read <= 0) {
                        if (read < 0) break
                        continue
                    }
                    val floats = FloatArray(read) { i -> pcm[i] / 32768.0f }
                    val hit = gate.push(floats, read)
                    if (hit != null) {
                        OverlayLog.i("wake: hit ${hit.length} chars")
                        onHit(hit)
                        return@withContext
                    }
                }
            } catch (e: Exception) {
                OverlayLog.w("wake: ${e.javaClass.simpleName}")
            } finally {
                runCatching { record.stop() }
                runCatching { record.release() }
                this@WakeService.record = null
            }
        }
    }

    private fun onHit(word: String) {
        handedOff = true
        WakeState.setHeard(word)
        WakeState.setListening(true)
        notice("在听：$word")
        OverlayLog.i("wake: opening turn")
        // Hand the microphone over: stop this service before the agent
        // opens it, then start the agent in command-window mode.
        stopListening()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
        AgentService.start(this, text = null, voice = true)
    }

    private fun notice(text: String) {
        runCatching {
            getSystemService(NotificationManager::class.java).notify(NOTIF_ID, buildNotification(text))
        }
    }

    private fun buildNotification(text: String): Notification {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val open = PendingIntent.getActivity(
            this, 0,
            Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP),
            flags,
        )
        val off = PendingIntent.getService(
            this, 1,
            Intent(this, WakeService::class.java).setAction(ACTION_WAKE_OFF),
            flags,
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("WorkDive · $text")
            .setContentText("说出唤醒词即可直接下指令，常驻监听会增加耗电")
            .setSmallIcon(R.drawable.mark)
            .setOngoing(true)
            .setColor(Color.BLACK)
            .setContentIntent(open)
            .setOnlyAlertOnce(true)
            .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(Notification.Action.Builder(null, "关闭唤醒", off).build())
            .build()
    }

    private fun stopListening() {
        job?.cancel()
        job = null
        record?.let { r -> runCatching { r.stop() }; runCatching { r.release() } }
        record = null
        WakeState.setArmed(false)
    }

    override fun onDestroy() {
        stopListening()
        if (!handedOff) WakeState.setListening(false)
        if (instance === this) instance = null
        scope.cancel()
        super.onDestroy()
    }
}
