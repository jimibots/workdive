package com.workdive.overlay

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import android.view.*
import android.view.ViewGroup.LayoutParams.*
import android.widget.*
import com.workdive.overlay.agent.AgentSession
import com.workdive.overlay.agent.OperatorSignals
import com.workdive.overlay.agent.TurnControl
import com.workdive.overlay.input.WorkDiveAccessibilityService
import com.workdive.overlay.model.ModelConfigStore
import com.workdive.overlay.voice.LocalAsr
import com.workdive.overlay.voice.SpeechModel
import com.workdive.overlay.voice.SpeechModelState
import com.workdive.overlay.voice.VoiceInput
import com.workdive.overlay.voice.WakePrefs
import com.workdive.overlay.voice.WakeState
import com.workdive.overlay.service.AgentService
import com.workdive.overlay.service.WakeService
import com.workdive.overlay.ui.*
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

enum class Page { HOME, GUIDE, SETTINGS, MODEL, SPEECH, WAKE, NETWORK, TOOLS, LOG, SESSION_LOG }

class MainActivity : Activity() {
    companion object {
        private const val MIC = 204
        private const val NOTIFY = 203
    }

    val prefs by lazy { getSharedPreferences("workdive_prefs", MODE_PRIVATE) }
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var frame: FrameLayout
    private var page = Page.HOME
    private var replay = false
    private var waiting: Step? = null
    private var accessDeadline = 0L
    private var promptAt = 0L
    private var pendingText: String? = null
    private var pendingVoice = false
    private var resuming = false
    private var rendered: Step? = null
    private var renderedTranscript = ""
    private var renderedInstruction = ""
    private var renderedTask = ""
    private var renderedStream = ""
    private var levelAt = 0L
    private var renderedError = ""
    private var resumed = false
    private val snapshot get() = AgentSession.state.value
    private val running get() = snapshot.running
    fun hasMic() = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
    /**
     * A bound service instance is the real signal. The Secure setting can be rolled back by
     * some vendor accessibility managers (vivo), so it is only a fallback.
     */
    private fun accessibilityReady(): Boolean =
        WorkDiveAccessibilityService.instance != null ||
            WorkDiveAccessibilityService.isEnabledInSettings(applicationContext)

    private fun step() = nextStep(hasMic(), accessibilityReady(), running, snapshot.error, snapshot.paused)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Keep a durable agent trace; logcat is unreliable on some ROMs.
        OverlayLog.attachSession(applicationContext)
        window.setDecorFitsSystemWindows(false)
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        frame = FrameLayout(this).apply {
            setBackgroundColor(paper)
            setOnApplyWindowInsetsListener { view, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or
                    WindowInsets.Type.displayCutout() or WindowInsets.Type.ime())
                view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
                insets
            }
        }
        setContentView(frame)
        page = if (prefs.getBoolean("voice_guided", false)) Page.HOME else Page.GUIDE
        savedInstanceState?.let {
            page = Page.valueOf(it.getString("page")!!)
            replay = it.getBoolean("replay")
        }
        onBackInvokedDispatcher.registerOnBackInvokedCallback(0) { back() }
        // The SenseVoice checkpoint is not in the APK: fetch it right after install so
        // the first voice command works. Already-ready or in-progress downloads are
        // left alone; the Settings -> 语音识别 page exposes pause/retry/delete.
        SpeechModel.refresh(this)
        if (SpeechModel.state.value != SpeechModelState.Ready) SpeechModel.start(this)
        // Publish the saved wake preference before first draw so the home
        // page can show "待唤醒" right away.
        WakePrefs.load(this).let { wp ->
            WakeState.armedWords = listOf(wp.word)
            WakeState.threshold = wp.threshold
            WakeState.setArmed(wp.enabled && hasMic())
        }
        show(page)
        // Keep the 语音识别 page live while the model downloads (percent / done / failed).
        scope.launch {
            var lastLabel = ""
            SpeechModel.state.collect { state ->
                val label = SpeechModel.label(state)
                if (label == lastLabel) return@collect
                lastLabel = label
                if (resumed && (page == Page.SPEECH || page == Page.SETTINGS)) show(page)
            }
        }
        scope.launch {
            AgentSession.state.collect {
                // Redraw on anything the home page prints, including live dictation.
                if (resumed && page == Page.HOME &&
                    (rendered != step() || renderedError != snapshot.error ||
                        renderedTranscript != snapshot.transcript ||
                        renderedInstruction != snapshot.instruction ||
                        renderedTask != snapshot.task ||
                        renderedStream != snapshot.streamText ||
                        (snapshot.listening && SystemClock.elapsedRealtime() - levelAt > 300))
                ) {
                    levelAt = SystemClock.elapsedRealtime()
                    // Live dictation ticks are redrawn in place: no fade, or it would flash.
                    show(Page.HOME, quiet = true)
                }
            }
        }
    }

    override fun onSaveInstanceState(out: Bundle) {
        super.onSaveInstanceState(out)
        out.putString("page", page.name)
        out.putBoolean("replay", replay)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(intent: Intent) {
        if (intent.action == Intent.ACTION_MAIN && intent.hasCategory(Intent.CATEGORY_LAUNCHER) &&
            waiting == null && prefs.getBoolean("voice_guided", false) && !running) {
            show(Page.HOME)
        }
    }

    private val refresh = object : Runnable {
        override fun run() {
            if (!resumed) return
            if (page == Page.HOME) {
                if (accessDeadline > 0) {
                    if (SystemClock.elapsedRealtime() >= accessDeadline) accessDeadline = 0
                    else if (WorkDiveAccessibilityService.ready(this@MainActivity)) {
                        accessDeadline = 0
                        proceed(step())
                        return
                    }
                }
                val current = step()
                if (current != rendered || renderedError != snapshot.error) show(Page.HOME)
            }
            frame.removeCallbacks(this)
            if (page == Page.HOME) frame.postDelayed(this, 500)
        }
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        // Arm the wake listener on every foreground visit: cheap when it is
        // already running or disabled, and it recovers after the app process
        // (or its service) was stopped by the system.
        WakeService.resumeIfArmed(this)
        TurnControl.enabled = prefs.getBoolean("takeover_pauses", true)
        // The operator came back to the WorkDive screen while a turn is running:
        // the phone belongs to the operator, so the turn pauses at its next checkpoint.
        if (running && !snapshot.paused) OperatorSignals.onReturnToApp()
        if (page == Page.HOME && running) show(page)
        frame.removeCallbacks(refresh)
        refresh.run()
    }

    override fun onPostResume() {
        super.onPostResume()
        if (page != Page.HOME || running) {
            resuming = false
            return
        }
        if (waiting == Step.ACCESS || waiting == Step.MIC) {
            resuming = if (waiting == Step.MIC) hasMic() else accessibilityReady()
            if (waiting == Step.ACCESS && !resuming) accessDeadline = SystemClock.elapsedRealtime() + 2000
            endPrompt()
        }
        if (resuming) {
            resuming = false
            proceed(step())
        }
    }

    override fun onPause() {
        accessDeadline = 0
        resumed = false
        frame.removeCallbacks(refresh)
        super.onPause()
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }

    fun back() {
        when (page) {
            Page.GUIDE -> finishGuide()
            Page.HOME -> {
                waiting = null
                moveTaskToBack(true)
            }
            Page.SETTINGS -> show(Page.HOME)
            Page.LOG -> show(Page.TOOLS)
            Page.SESSION_LOG -> show(Page.SETTINGS)
            else -> show(Page.SETTINGS)
        }
    }

    fun startGuide() {
        replay = true
        show(Page.GUIDE)
    }

    private fun finishGuide() {
        prefs.edit().putBoolean("voice_guided", true).apply()
        show(if (replay) Page.SETTINGS else Page.HOME)
    }

    fun show(target: Page, quiet: Boolean = false) {
        if (target != page) window.insetsController?.hide(WindowInsets.Type.ime())
        page = target
        frame.removeCallbacks(refresh)
        if (resumed && page == Page.HOME) frame.postDelayed(refresh, 500)
        if (page in setOf(Page.MODEL, Page.NETWORK, Page.LOG)) {
            window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        } else window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
        val content = when (target) {
            Page.HOME -> home()
            Page.GUIDE -> guide(
                model = ModelConfigStore.load(this).model.ifBlank { "未配置" },
                next = {
                    replay = false
                    finishGuide()
                    beginVoice()
                },
                finish = ::finishGuide,
                onEditModel = { show(Page.MODEL) },
            )
            else -> settingsPage(target)
        }
        val margin = if (resources.configuration.screenWidthDp < 360) 16 else 24
        content.setPadding(dp(margin), dp(10), dp(margin), dp(28))
        val scroller = ScrollView(this).apply {
            isFillViewport = true
            isVerticalScrollBarEnabled = false
            addView(content)
        }
        frame.removeAllViews()
        frame.addView(scroller, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT, Gravity.CENTER).apply {
            val limit = if (wide && page == Page.HOME) 780 else 520
            if (resources.configuration.screenWidthDp > limit) width = dp(limit)
        })
        if (quiet) scroller.alpha = 1f
        else {
            scroller.alpha = .55f
            scroller.animate().alpha(1f).setDuration(160).start()
        }
    }

    private val wide get() = resources.configuration.screenWidthDp >= 560 &&
        resources.configuration.screenHeightDp < 520

    private fun home() = stack().apply {
        val current = step()
        rendered = current
        renderedError = snapshot.error
        renderedTranscript = snapshot.transcript
        renderedInstruction = snapshot.instruction
        renderedTask = snapshot.task
        renderedStream = snapshot.streamText
        put(stack(false).apply {
            put(label("WorkDive", 22, bold = true).apply { gravity = Gravity.START }, w = 0, weight = 1f)
            put(icon(Glyph.SETTINGS, "设置", soft) { show(Page.SETTINGS) }, w = dp(48), h = dp(48))
        })
        val heading = label(if (snapshot.listening) "正在听…" else current.title, if (wide) 24 else 30, bold = true).apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            isAccessibilityHeading = true
        }
        val identity = stack().apply {
            val size = if (wide) 74 else 112
            put(Brand(context), w = dp(size), h = dp(size))
            put(heading, if (wide) 14 else 28)
            val detail = when {
                snapshot.listening -> if (snapshot.transcript.isEmpty()) "请说出你的指令" else "正在听…说完自动执行"
                running -> snapshot.status
                current == Step.MIC -> "仅在执行期间使用麦克风"
                current == Step.ACCESS -> "用于按指令点按、滑动和输入文字"
                current == Step.READY && WakeState.armed.value ->
                    "待唤醒：说「${WakeState.firstWord}」或点下方开始"
                current == Step.READY -> "说一句话，模型看屏幕后帮你操作"
                current == Step.RETRY -> snapshot.error.ifEmpty { "上次执行中断" }
                else -> ""
            }
            if (detail.isNotEmpty()) put(label(detail, 16, muted), 12)
            if (snapshot.task.isNotEmpty()) {
                put(label("任务：${snapshot.task}", 15, ink, bold = true).apply {
                    maxLines = 2
                    contentDescription = if (snapshot.taskLasting) "当前任务（持续）：${snapshot.task}" else "当前任务：${snapshot.task}"
                }, 8)
            }
            // Live dictation: the transcript streams in while the user is still talking.
            val heard = when {
                snapshot.listening -> snapshot.transcript
                snapshot.instruction.isNotEmpty() -> snapshot.instruction
                else -> ""
            }
            if (snapshot.listening) {
                put(voiceBars(snapshot.level), 10, w = dp(44), h = dp(32))
            }
            if (heard.isNotEmpty()) {
                put(label(
                    if (snapshot.listening && snapshot.instruction.isEmpty()) "听到：$heard" else "指令：$heard",
                    if (snapshot.listening) 20 else 18, ink, bold = true,
                ).apply {
                    accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
                    maxLines = 3
                }, 10)
            }
            if (running && snapshot.streamText.isNotEmpty()) {
                put(label("模型：${snapshot.streamText}", 14, muted).apply { maxLines = 3 }, 8)
            }
            if (snapshot.result.isNotEmpty() && !running) {
                put(label("结果：${snapshot.result}", 16, ink), 12)
            }
        }
        val controls = stack().apply {
            val input = EditText(context).apply {
                hint = "输入指令，例如：打开设置"
                contentDescription = "指令输入"
                setTextColor(ink)
                setHintTextColor(muted)
                textSize = 16f
                isSingleLine = true
                background = null
                // Right inset leaves room for the Execute pill riding inside the box.
                setPadding(dp(16), dp(12), dp(80), dp(12))
                minimumHeight = dp(52)
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
                isSaveEnabled = false
                isEnabled = !running
                setOnEditorActionListener { view, _, _ ->
                    submitText((view as? EditText)?.text?.toString().orEmpty())
                    true
                }
            }
            // One-piece field: the Execute pill sits inside the input box at its trailing end.
            val run = label("执行", 15, paper, bold = true).apply {
                action(ink, 13) { submitText(input.text.toString()) }
                minimumHeight = dp(38)
                minimumWidth = dp(56)
                setPadding(dp(14), 0, dp(14), 0)
                gravity = Gravity.CENTER
                isEnabled = !running
                alpha = if (running) 0.4f else 1f
            }
            val box = FrameLayout(context).apply {
                background = shape(soft, 16)
                addView(input, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
                addView(run, FrameLayout.LayoutParams(WRAP_CONTENT, dp(38), Gravity.END or Gravity.CENTER_VERTICAL).apply {
                    marginEnd = dp(7)
                })
                setOnClickListener { if (!running) { input.requestFocus(); showKeyboard(input) } }
            }
            put(box, w = if (wide) MATCH_PARENT else minOf(dp(300), dp(resources.configuration.screenWidthDp - 48)))
            if (running && snapshot.paused) {
                put(stack(false).apply {
                    put(button("继续", true) { resumeAgent() }, w = 0, weight = 1f)
                    put(View(context), w = dp(12), h = 1)
                    put(button("停止") { stopAgent() }, w = 0, weight = 1f)
                }, 12)
            } else if (running) {
                put(button("停止", true) { stopAgent() }, 12)
            } else {
                put(button("语音指令", true) { beginVoice() }, 12)
            }
        }
        if (wide) {
            put(stack(false).apply {
                put(identity, w = 0, weight = 1f)
                put(View(context), w = dp(20), h = 1)
                put(controls, w = 0, weight = 1f)
            }, 12, weight = 1f)
        } else {
            put(View(context), h = dp(24), weight = 1f)
            put(identity)
            put(View(context), h = dp(36), weight = 1.15f)
            put(controls)
        }
    }

    private fun submitText(raw: String) {
        val text = raw.trim()
        if (text.isEmpty()) {
            toast("请输入指令")
            return
        }
        if (running) {
            toast("正在执行中，请先停止")
            return
        }
        if (!ensurePermissions()) return
        pendingText = text
        pendingVoice = false
        show(Page.HOME)
        startAgent()
    }

    private fun ensurePermissions(): Boolean {
        if (!hasMic()) {
            if (prefs.getBoolean("mic_asked", false) &&
                !shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO)) {
                toast("请在权限中允许使用麦克风")
                open(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, android.net.Uri.parse("package:$packageName")))
            } else {
                prefs.edit().putBoolean("mic_asked", true).apply()
                prompt(Step.MIC)
                requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), MIC)
            }
            return false
        }
        if (!accessibilityReady()) {
            AlertDialog.Builder(this)
                .setTitle("开启操作助手")
                .setMessage("在已安装的服务中开启 WorkDive，允许它按你的指令点按、滑动和输入文字。")
                .setPositiveButton("前往设置") { _, _ ->
                    prompt(Step.ACCESS)
                    open(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
                }.setNegativeButton("稍后", null).show()
            return false
        }
        return true
    }

    /** Kick off one agent session: asks for notification permission once, then starts the service. */
    private fun startAgent() {
        if (running) return
        if (pendingVoice && !VoiceInput.hasMicPermission(this)) {
            toast("请先允许使用麦克风")
            return
        }
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED &&
            !prefs.getBoolean("asked_notify", false)) {
            prefs.edit().putBoolean("asked_notify", true).apply()
            prompt(Step.READY)
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), NOTIFY)
            return
        }
        launchAgent()
    }

    private fun launchAgent() {
        val text = pendingText
        val voice = pendingVoice
        pendingText = null
        pendingVoice = false
        AgentSession.idle(ModelConfigStore.load(this).model)
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            toast("通知权限未开启，状态可能不可见")
        }
        AgentService.start(this, text, voice)
    }

    fun stopAgent() {
        pendingText = null
        pendingVoice = false
        AgentService.stop(this)
        AgentSession.idle()
        show(Page.HOME)
    }

    /** Continue a turn paused by the operator's own touch/key/screen-off. */
    fun resumeAgent() {
        AgentService.resume(this)
        show(Page.HOME)
    }

    fun beginVoice() {
        // Recognition runs on device (sherpa-onnx), so no vendor assistant is involved.
        if (!VoiceInput.hasMicPermission(this)) {
            ensurePermissions()
            return
        }
        if (!ensurePermissions()) return
        if (LocalAsr.isReady(this) || LocalAsr.isLoaded()) {
            pendingText = null
            pendingVoice = true
            startAgent()
            return
        }
        // Model not downloaded yet (or download failed): explain and open its settings page,
        // where the download can be watched, paused or retried.
        val state = SpeechModel.state.value
        if (state is SpeechModelState.Downloading) {
            toast("语音模型正在下载 ${state.percent}%，完成后即可使用")
        } else if (state is SpeechModelState.Failed) {
            toast("语音模型下载失败：${state.reason}")
        } else {
            toast("请先下载语音模型（约 ${SpeechModel.SIZE_LABEL}）")
        }
        show(Page.SPEECH)
    }

    /** Put the cursor in the instruction box so text input is one tap away. */
    private fun focusInstructionBox() {
        show(Page.HOME)
        frame.postDelayed({
            val box = findInstructionBox(frame)
            box?.requestFocus()
            box?.performClick()
        }, 250)
    }

    private fun findInstructionBox(view: android.view.View): EditText? {
        if (view is EditText && view.contentDescription?.toString() == "指令输入") return view
        if (view is android.view.ViewGroup) {
            for (i in 0 until view.childCount) findInstructionBox(view.getChildAt(i))?.let { return it }
        }
        return null
    }

    private fun showKeyboard(input: EditText) {
        val imm = getSystemService(android.view.inputmethod.InputMethodManager::class.java)
        imm?.showSoftInput(input, android.view.inputmethod.InputMethodManager.SHOW_IMPLICIT)
    }

    private fun prompt(step: Step) {
        waiting = step
        promptAt = SystemClock.elapsedRealtime()
    }

    private fun endPrompt() {
        waiting = null
    }

    private fun proceed(current: Step) {
        when (current) {
            Step.RUNNING -> stopAgent()
            Step.PAUSED -> resumeAgent()
            Step.MIC -> {
                if (prefs.getBoolean("mic_asked", false) &&
                    !shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO)) {
                    toast("请在权限中允许使用麦克风")
                    prompt(Step.MIC)
                    open(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, android.net.Uri.parse("package:$packageName")))
                } else {
                    prefs.edit().putBoolean("mic_asked", true).apply()
                    prompt(current)
                    requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), MIC)
                }
            }
            Step.ACCESS -> AlertDialog.Builder(this)
                .setTitle(current.title)
                .setMessage("在已安装的服务中开启 WorkDive，允许它按你的指令点按、滑动和输入文字。")
                .setPositiveButton("前往设置") { _, _ ->
                    prompt(current)
                    open(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
                }.setNegativeButton("稍后", null).show()
            Step.READY, Step.RETRY -> {
                if (current == Step.RETRY) AgentSession.idle(ModelConfigStore.load(this).model)
                beginVoice()
            }
        }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == MIC && waiting == Step.MIC) {
            endPrompt()
            if (!hasMic()) toast("未开启麦克风，可在首页重新授权")
            else resuming = true
        } else if (requestCode == NOTIFY && waiting == Step.READY) {
            endPrompt()
            if (pendingText != null || pendingVoice) launchAgent()
        }
    }

    fun open(intent: Intent) {
        runCatching { startActivity(intent) }.onFailure { toast("无法打开，请从系统设置进入") }
    }

    fun toast(text: String) = Toast.makeText(this, text, Toast.LENGTH_SHORT).show()

    /** Ask for the microphone permission from a settings page button. */
    fun requestMics() {
        if (Build.VERSION.SDK_INT >= 23 && !hasMic()) {
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), MIC)
        }
    }
}
