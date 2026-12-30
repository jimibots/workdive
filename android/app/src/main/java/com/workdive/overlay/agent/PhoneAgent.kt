package com.workdive.overlay.agent

import android.graphics.Bitmap
import android.graphics.Rect
import android.util.Base64
import com.workdive.overlay.OverlayLog
import com.workdive.overlay.capture.Geometry
import com.workdive.overlay.capture.ScreenGeometry
import com.workdive.overlay.input.AppLauncher
import com.workdive.overlay.input.InputBackend
import com.workdive.overlay.input.InputStatus
import com.workdive.overlay.input.WorkDiveAccessibilityService
import com.workdive.overlay.model.ChatClient
import com.workdive.overlay.model.CostLedger
import com.workdive.overlay.model.ModelConfig
import com.workdive.overlay.model.ToolCall
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import kotlin.math.abs

/**
 * Screenshot + OpenAI-compatible function-calling loop that drives the phone
 * through the existing accessibility backend. Replaces the Skydive WebRTC channel.
 *
 * Mirrors the desktop SayHand-inspired additions:
 * - replies stream (SSE) with assistant text shown live; a streamed tool call whose
 *   arguments just became complete warms the pre-tap frame (see `guardTargetDrift`);
 * - `task {name, lasting}` names the current task; `wait {for: screen|step|user}` waits
 *   on the screen settling or the operator acting; `look_back {seconds_ago}` attaches a
 *   recent frame for comparison without replacing the current screen;
 * - the operator can pause a running turn at any checkpoint (`AgentGate`), and Resume
 *   continues from that turn;
 * - every model call is charged to a persisted cost ledger with fail-closed caps.
 */
class PhoneAgent(
    private val config: ModelConfig,
    private val proxyUrl: String?,
    private val screenshot: () -> Bitmap?,
    private val backend: () -> InputBackend?,
    private val geometry: () -> ScreenGeometry,
    private val appLauncher: (String) -> String = { AppLauncher.NOT_FOUND },
    private val maxSteps: Int = 8,
    private val onStep: (Int, String) -> Unit = { _, _ -> },
    /** Package of our own UI: tapping it risks hitting the in-app stop button. */
    private val selfPackage: String = "",
    /** Foreground package provider (injectable for tests). */
    private val foreground: () -> String = { WorkDiveAccessibilityService.activePackage().orEmpty() },
    /** Pause/wake checkpoint (defaults to the app-wide [TurnControl]). */
    private val gate: AgentGate = TurnControl,
    /** Recent frames for `look_back`; also fed with every model-visible frame. */
    private val frames: FrameHistory = FrameHistory(),
    /** Live assistant text while a streamed reply arrives. */
    private val onStream: (String) -> Unit = {},
    /** Last voice capture for `wait for user` (null when voice is unavailable). */
    private val listen: (suspend () -> String?)? = null,
    /** Cost ledger charged after each model call; null disables budget checks (tests). */
    private val ledger: CostLedger? = null,
    private val dailyLimitMicroUsd: Long? = null,
    private val totalLimitMicroUsd: Long? = null,
    private val clock: () -> Long = { System.currentTimeMillis() },
) {
    private val client = ChatClient(config, proxyUrl)
    private val history = ArrayList<JSONObject>()
    private var cursorX = 0f
    private var cursorY = 0f
    private var cursorReady = false
    /** The last frame handed to the model, kept to detect a target moving before a tap. */
    private var lastFrame: Bitmap? = null

    /** A frame fetched while a streamed tap call was still arriving, for the drift guard. */
    @Volatile
    private var warmFrame: Pair<String, Bitmap>? = null

    private fun systemPrompt(geo: ScreenGeometry): String =
        "你是 Android 手机上的语音控制助手，用工具操作这台手机，不是 macOS（computer.platform 仅表示桥接）。\n" +
            "截图分辨率为 ${geo.videoW}x${geo.videoH}，工具坐标一律用截图像素（左上 0,0）。\n" +
            "- tap(x,y)：点按；long_press(x,y,ms)：长按；swipe(x1,y1,x2,y2,ms)：滑动；\n" +
            "  input_text(text)：向当前输入框输入文字；press_key(key)：back/home/recents/enter/backspace；\n" +
            "  open_app(名称或包名)：打开应用；scroll(direction,distance)：上下滚动。\n" +
            "- 确定的连续操作一次给全，不要一步一问：一串字符或算式用一次 input_text 整串传入（不要一个字一个 tool call），\n" +
            "  连续的按键（如回车、退格、返回）可以在同一轮里并行给出多个 tool call，系统会按顺序执行完再截一次图。\n" +
            "- 需要看新截图才能决定下一步时（点按后界面变了、要滚动找目标），再单独发动作；不要点状态栏或导航栏。\n" +
            "- task(name, lasting)：给当前任务起个简短名字显示在首页（name 留空清除）；lasting=true 表示这个任务会持续很久，直到用户结束。\n" +
            "- wait(ms)：等待若干毫秒；wait(for=\"screen\", max_ms)：等画面不再变化（加载完成）；\n" +
            "  wait(for=\"step\", max_ms)：用户说“等我一下/我来弄”时，等用户亲手操作完再继续；\n" +
            "  wait(for=\"user\", max_ms)：等用户再说一句话（或动手操作）。max_ms 默认 8000。\n" +
            "- look_back(seconds_ago)：查看最近 60 秒内的旧画面（默认 5 秒前），只用于对比；\n" +
            "  旧画面的坐标不能直接点，要操作当前屏幕请以最新截图为依据。\n" +
            "- 如果同一个动作重复后界面没有变化，说明它无效：改用别的做法，或直接说明结果。\n" +
            "- 目标已经达成、或无法继续时，立即停止调用工具并用一句话说明结果。\n" +
            "- 用户用中文说话，直接用简短中文说明结果。"

    suspend fun run(instruction: String): String {
        val geo = geometry()
        cursorX = geo.videoW / 2f
        cursorY = geo.videoH / 2f
        cursorReady = true
        cancelHint = instruction.contains("WorkDive", ignoreCase = true) &&
            selfPackage.isNotBlank()
        history.clear()
        history.add(JSONObject().put("role", "system").put("content", systemPrompt(geo)))
        val opening = screenshot()
        lastFrame = opening
        keepFrame(opening)
        history.add(userMessage(instruction, opening))
        onStep(0, "正在请求模型…")
        var lastText = ""
        var lastAction = ""
        var repeats = 0
        for (step in 1..maxSteps) {
            // A pause waits here, between steps: never in the middle of a tool call.
            if (awaitCheckpoint()) {
                val fresh = screenshot()
                if (fresh != null) {
                    lastFrame = fresh
                    keepFrame(fresh)
                    history.add(userMessage("用户刚刚操作过屏幕，这是现在的画面：", fresh))
                    lastAction = ""
                    repeats = 0
                }
            }
            ledger?.blockReason(clock(), dailyLimitMicroUsd, totalLimitMicroUsd)?.let { why ->
                OverlayLog.w("agent stop: $why")
                return why
            }
            val before = clock()
            val streamed = StringBuilder()
            onStream("")
            val reply = withContext(Dispatchers.IO) {
                client.chat(
                    history, tools, stream = true,
                    onDelta = { delta ->
                        streamed.append(delta)
                        onStream(streamed.toString())
                    },
                    onPreview = { call -> warmFetch(call) },
                )
            }
            reply.usage?.let { usage ->
                val charged = ledger?.record(config.model, usage, before)
                OverlayLog.i("agent usage in=${usage.inputTokens} cached=${usage.cachedTokens} out=${usage.outputTokens} charged=$charged")
            }
            if (reply.content.isNotBlank()) lastText = reply.content.trim()
            OverlayLog.i("agent step=$step finish=${reply.finishReason} text=${reply.content.take(40)} tools=${reply.toolCalls.size} streamed=${reply.streamed}")
            if (reply.toolCalls.isEmpty()) {
                return lastText.ifEmpty { "完成" }
            }
            val signatureParts = reply.toolCalls.joinToString("|") { actionSignature(it.name, it.arguments) }
            val hasInput = reply.toolCalls.any { it.name !in PASSIVE_TOOLS }
            val signature = signatureParts
            if (hasInput && signature == lastAction) {
                repeats++
                // Two identical batches in a row means the screen is not reacting: stop instead of burning steps.
                if (repeats >= 2) {
                    OverlayLog.w("agent stop: repeated ${repeats + 1}x $signature")
                    return lastText.ifEmpty { "界面没有响应，已停止" }
                }
            } else if (hasInput) {
                lastAction = signature
                repeats = 0
            }
            val assistant = JSONObject().put("role", "assistant").put("content", reply.content)
            assistant.put("tool_calls", JSONArray().apply {
                reply.toolCalls.forEach { c ->
                    put(JSONObject().put("id", c.id).put("type", "function").put(
                        "function", JSONObject().put("name", c.name).put("arguments", c.arguments)))
                }
            })
            history.add(assistant)
            val recalls = ArrayList<Pair<Int, Bitmap>>()
            for (c in reply.toolCalls) {
                onStep(step, "执行：${c.name}")
                // A pause requested while the batch was in flight takes effect before the next tool.
                awaitCheckpoint()
                val result = runCatching {
                    guardSelfTap(c.name) ?: guardTargetDrift(c.name, c.arguments, geo) ?: execute(c.name, c.arguments, geo)
                }.getOrElse {
                    JSONObject().put("ok", false).put("error", it.message ?: "tool_failed")
                }
                when (c.name) {
                    "look_back" -> if (result.optBoolean("ok", false)) recallFrame(c.arguments)?.let { recalls.add(it) }
                    "task" -> applyTask(c.arguments)
                }
                OverlayLog.i("agent tool ${c.name} -> ${result.toString().take(160)}")
                history.add(JSONObject().put("role", "tool").put("tool_call_id", c.id).put("content", result.toString()))
                delay(settleDelay(c.name))
            }
            // A look_back frame is attached after its tool result and never replaces the live screen.
            for ((ago, bmp) in recalls) {
                history.add(userMessage("这是约 $ago 秒前的画面，仅用于对比；不要按旧画面的坐标操作，操作前请看当前屏幕。", bmp))
            }
            // Attach the fresh screen after every batch of tools.
            val fresh = screenshot()
            lastFrame = fresh
            keepFrame(fresh)
            history.add(userMessage("当前屏幕：", fresh))
            val foreground = foregroundPackage()
            // Our own activity is in front: the stop button sits under the model's taps, so stop here.
            if (foreground == selfPackage && cancelHint) {
                OverlayLog.w("agent stop: our own screen is in front after $step steps")
                return lastText.ifEmpty { "已回到 WorkDive，可继续发指令" }
            }
            val hint = buildString {
                if (foreground.isNotBlank()) append("前台应用：").append(foreground)
                if (repeats > 0) {
                    append(if (isEmpty()) "" else "。")
                    append("刚才的同一个动作已经执行了 ${repeats + 1} 次，界面可能没有变化：换个做法，或直接回复结果。")
                }
            }
            if (hint.isNotBlank()) {
                history.add(JSONObject().put("role", "user").put("content", hint))
            }
        }
        return lastText.ifEmpty { "达到最大步数" }
    }

    /** Set when the instruction itself asks to come back to WorkDive. */
    private var cancelHint = false

    /** Foreground package, so the model can tell whether its action landed. */
    private fun foregroundPackage(): String = runCatching { foreground() }.getOrDefault("")

    /** Suspends while paused; true when the turn actually had to wait. */
    private suspend fun awaitCheckpoint(): Boolean = gate.checkpoint()

    private fun keepFrame(bmp: Bitmap?) {
        if (bmp == null) return
        runCatching { frames.remember(bmp) }.onFailure { OverlayLog.w("frames: ${it.javaClass.simpleName}") }
    }

    /** Remember the frame a streamed call will need and fetch it off the network thread. */
    private fun warmFetch(call: ToolCall) {
        val key = WaitGate.previewKey(call.name, call.arguments) ?: return
        synchronized(this) {
            if (warmFrame?.first == key) return
            warmFrame = null
        }
        Thread({
            val bmp = runCatching { screenshot() }.getOrNull() ?: return@Thread
            synchronized(this) { warmFrame = key to bmp }
        }, "wd-warm-frame").apply { isDaemon = true }.start()
    }

    /**
     * Pause between two tool calls of the same batch. Text and key input commit
     * synchronously into the focused field, so they only need a short beat;
     * pointer actions wait longer for the window to react before the next one.
     */
    private fun settleDelay(name: String): Long = when (name) {
        "input_text", "press_key" -> 120L
        else -> 450L
    }


    private fun userMessage(text: String, bmp: Bitmap?): JSONObject {
        val parts = JSONArray().put(JSONObject().put("type", "text").put("text", text))
        if (bmp != null) {
            val url = "data:image/jpeg;base64," + encodeJpeg(bmp, 1024)
            parts.put(JSONObject().put("type", "image_url").put("image_url", JSONObject().put("url", url)))
        }
        return JSONObject().put("role", "user").put("content", parts)
    }

    private fun encodeJpeg(bmp: Bitmap, maxEdge: Int): String {
        val scale = minOf(1f, maxEdge.toFloat() / maxOf(bmp.width, bmp.height))
        val w = (bmp.width * scale).toInt().coerceAtLeast(1)
        val h = (bmp.height * scale).toInt().coerceAtLeast(1)
        val scaled = if (scale < 1f) Bitmap.createScaledBitmap(bmp, w, h, true) else bmp
        val out = ByteArrayOutputStream()
        scaled.compress(Bitmap.CompressFormat.JPEG, 70, out)
        if (scaled !== bmp) scaled.recycle()
        return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
    }

    private suspend fun execute(name: String, arguments: String, geo: ScreenGeometry): JSONObject {
        val a = runCatching { JSONObject(arguments.ifBlank { "{}" }) }.getOrDefault(JSONObject())
        // The three desktop-style tools need no accessibility backend.
        if (name == "task") return taskResult(a)
        if (name == "wait") return waitResult(a)
        if (name == "look_back") return lookBackResult(a)
        val svc = backend() ?: return error("无障碍服务未连接")
        fun px(x: Float) = geo.toPhysicalX(x).toFloat()
        fun py(y: Float) = geo.toPhysicalY(y).toFloat()
        fun num(key: String, fallback: Float): Float {
            val v = a.opt(key)
            return when (v) {
                is Number -> v.toFloat()
                is String -> v.trim().toFloatOrNull() ?: fallback
                else -> fallback
            }
        }
        return when (name) {
            "tap" -> {
                val x = num("x", cursorX); val y = num("y", cursorY)
                cursorX = x; cursorY = y
                val ok = svc.tap(px(x), py(y), 60L)
                JSONObject().put("ok", ok).put("detail", "tap(${x.toInt()},${y.toInt()})")
            }
            "long_press" -> {
                val x = num("x", cursorX); val y = num("y", cursorY)
                val ms = num("ms", 650f).toLong().coerceIn(300L, 3000L)
                cursorX = x; cursorY = y
                val ok = svc.tap(px(x), py(y), ms)
                JSONObject().put("ok", ok).put("detail", "long_press(${x.toInt()},${y.toInt()},${ms}ms)")
            }
            "swipe" -> {
                val x1 = num("x1", cursorX); val y1 = num("y1", cursorY)
                val x2 = num("x2", x1); val y2 = num("y2", y1)
                val ms = num("ms", 300f).toLong().coerceIn(80L, 2000L)
                val steps = 10
                val pts = (0..steps).map { i ->
                    val t = i.toFloat() / steps
                    (px(x1) + (px(x2) - px(x1)) * t) to (py(y1) + (py(y2) - py(y1)) * t)
                }
                val ok = svc.swipe(pts, ms)
                JSONObject().put("ok", ok).put("detail", "swipe(${x1.toInt()},${y1.toInt()} -> ${x2.toInt()},${y2.toInt()})")
            }
            "input_text" -> {
                val text = a.optString("text")
                if (text.isEmpty()) return JSONObject().put("ok", false).put("error", "empty_text")
                val via = svc.typeText(text)
                val ok = via != InputStatus.NO_INPUT_TARGET && via != InputStatus.UNHANDLED
                JSONObject().put("ok", ok).put("detail", via)
            }
            "press_key" -> {
                val key = a.optString("key").lowercase().trim()
                when (key) {
                    "back", "esc", "escape" -> JSONObject().put("ok", svc.globalBack()).put("detail", "back")
                    "home" -> JSONObject().put("ok", svc.globalHome()).put("detail", "home")
                    "recents", "recent", "overview" -> JSONObject().put("ok", svc.globalRecents()).put("detail", "recents")
                    "notifications" -> JSONObject().put("ok", svc.globalNotifications()).put("detail", "notifications")
                    "enter", "return" -> {
                        val via = svc.pressEnter()
                        JSONObject().put("ok", via != InputStatus.NO_INPUT_TARGET && via != InputStatus.UNHANDLED).put("detail", via)
                    }
                    "backspace", "delete" -> {
                        val via = svc.backspace()
                        JSONObject().put("ok", via != InputStatus.NO_INPUT_TARGET && via != InputStatus.UNHANDLED).put("detail", via)
                    }
                    else -> JSONObject().put("ok", false).put("error", "unsupported_key")
                }
            }
            "open_app" -> {
                val app = a.optString("app").ifEmpty { a.optString("name") }.ifEmpty { a.optString("package") }
                val status = appLauncher(app)
                JSONObject().put("ok", status == AppLauncher.SUCCEEDED).put("detail", status)
            }
            "scroll" -> {
                val dir = a.optString("direction", "down").lowercase()
                val dist = num("distance", geo.videoH * 0.35f)
                val x = (geo.videoW / 2f); val y = geo.videoH / 2f
                val (dy) = if (dir == "up") listOf(-dist) else listOf(dist)
                val (y1, y2) = if (dy > 0) (y + dist / 2) to (y - dist / 2) else (y - dist / 2) to (y + dist / 2)
                val pts = (0..10).map { i -> px(x) to py(y1 + (y2 - y1) * i / 10f) }
                val ok = svc.swipe(pts, 260L)
                JSONObject().put("ok", ok).put("detail", "scroll($dir)")
            }
            else -> JSONObject().put("ok", false).put("error", "unknown_tool")
        }
    }

    /** `task {name, lasting}`: names (or clears) the task; kept in the session snapshot. */
    private fun taskResult(a: JSONObject): JSONObject {
        val name = a.optString("name").trim().ifEmpty { null }
        val lasting = a.optBoolean("lasting", false)
        AgentSession.setTask(name, lasting)
        return JSONObject().put("ok", true).put("detail", if (name == null) "cleared" else "task=$name lasting=$lasting")
    }

    /** Apply a `task` call from the accepted batch (even if execution was skipped). */
    private fun applyTask(arguments: String) {
        runCatching { JSONObject(arguments.ifBlank { "{}" }) }.getOrNull()?.let { taskResult(it) }
    }

    /** `wait {ms}` / `wait {for: screen|step|user, max_ms}`. */
    private suspend fun waitResult(a: JSONObject): JSONObject {
        val mode = a.optString("for").lowercase().trim()
        if (mode.isEmpty()) {
            val ms = a.optLong("ms", 0L).coerceIn(0L, WaitGate.MAX_MAX_MS)
            if (ms > 0) delay(ms)
            return JSONObject().put("ok", true).put("detail", "waited ${ms}ms")
        }
        val maxMs = WaitGate.clampMaxMs(a.optLong("max_ms", WaitGate.DEFAULT_MAX_MS))
        val detail = when (mode) {
            "screen" -> waitScreen(maxMs)
            "step", "user" -> waitOperator(mode, maxMs)
            else -> return JSONObject().put("ok", false).put("error", "bad_wait_mode")
        }
        return JSONObject().put("ok", true).put("detail", detail)
    }

    /** Poll until two consecutive frames are unchanged (screen settled) or [maxMs] passes. */
    private suspend fun waitScreen(maxMs: Long): String {
        val stable = WaitGate.ScreenStable { a, b -> sameFrame(a, b) }
        val start = clock()
        var polls = 0
        while (polls < 600) {
            val elapsed = clock() - start
            if (elapsed >= maxMs) break
            val frame = screenshot()?.let { thumb(it) }
            if (stable.accept(frame)) return "screen stable after ${clock() - start}ms"
            val sleep = WaitGate.nextSleep(clock() - start, maxMs)
            if (sleep <= 0) break
            delay(sleep)
            polls++
        }
        return "waited ${clock() - start}ms (screen still changing)"
    }

    /**
     * `step`: ends when the operator touches the screen / presses a key / wakes the turn.
     * `user`: also ends when the user says something (through [listen], which may return
     * an already-listening transcript at once and null when there is none).
     */
    private suspend fun waitOperator(mode: String, maxMs: Long): String {
        val start = clock()
        val startedSeq = gate.wakeSeq()
        while (true) {
            val elapsed = clock() - start
            if (elapsed >= maxMs) return "timeout after ${elapsed}ms"
            val woken = gate.awaitWake(startedSeq, minOf(4_000L, maxMs - elapsed))
            if (woken || WaitGate.woke(startedSeq, gate.wakeSeq())) return "operator acted"
            val capture = listen
            if (mode == "user" && capture != null) {
                val heard = runCatching { capture() }.getOrNull()
                if (!heard.isNullOrBlank()) {
                    OverlayLog.i("wait user heard ${heard.length} chars")
                    return "用户说：" + heard.trim().take(60)
                }
            }
        }
    }

    /** `look_back {seconds_ago}`: finds the closest old frame, to be attached after the tool result. */
    private fun lookBackResult(a: JSONObject): JSONObject {
        val ago = a.optInt("seconds_ago", 5).coerceIn(0, 60)
        val found = runCatching { frames.about(ago) }.getOrNull()
        return if (found == null) {
            JSONObject().put("ok", false).put("error", "no_history")
                .put("detail", "没有约 ${ago} 秒前的画面（历史只保留最近 60 秒），请看当前屏幕。")
        } else {
            JSONObject().put("ok", true).put("detail", "attached frame from about ${ago}s ago")
        }
    }

    /** Resolve the frame requested by `look_back` so the loop can attach it to the result. */
    private fun recallFrame(arguments: String): Pair<Int, Bitmap>? {
        val ago = runCatching { JSONObject(arguments.ifBlank { "{}" }).optInt("seconds_ago", 5) }.getOrDefault(5).coerceIn(0, 60)
        val bmp = runCatching { frames.about(ago) }.getOrNull() ?: return null
        return ago to bmp
    }

    /** Downscaled ARGB thumb used only to compare two frames for stability. */
    private fun thumb(bmp: Bitmap): IntArray {
        val size = 32
        val w = bmp.width
        val h = bmp.height
        if (w <= 0 || h <= 0) return IntArray(size * size)
        val out = IntArray(size * size)
        for (y in 0 until size) {
            val sy = (y * h / size).coerceIn(0, h - 1)
            for (x in 0 until size) {
                val sx = (x * w / size).coerceIn(0, w - 1)
                out[y * size + x] = bmp.getPixel(sx, sy)
            }
        }
        return out
    }

    /** Two 32x32 thumbs count as the same frame when almost no cell changed by > 24. */
    private fun sameFrame(a: IntArray, b: IntArray): Boolean {
        if (a.size != b.size || a.isEmpty()) return false
        var changed = 0
        for (i in a.indices) {
            val p = a[i]; val q = b[i]
            val d = maxOf(
                abs(((p shr 16) and 0xFF) - ((q shr 16) and 0xFF)),
                abs(((p shr 8) and 0xFF) - ((q shr 8) and 0xFF)),
                abs((p and 0xFF) - (q and 0xFF)),
            )
            if (d > 24) changed++
        }
        return changed <= a.size / 10
    }

    /**
     * Before a tap or long-press, look at the screen again: if the area around the target no
     * longer matches the frame the model saw (list scrolled, spinner replaced the button, a
     * dialog opened over it), refuse and tell it to look at a fresh screenshot.
     *
     * A frame fetched while the streamed tool call was arriving is reused when it matches
     * the same target (the advisory warm-up), so the guard costs no extra capture then.
     *
     * Only pixel input is guarded: a swipe or key press is a whole-screen gesture and the
     * window heuristic does not apply to it.
     */
    private fun guardTargetDrift(name: String, arguments: String, geo: ScreenGeometry): JSONObject? {
        if (name != "tap" && name != "long_press") return null
        val before = lastFrame ?: return null
        val a = runCatching { JSONObject(arguments.ifBlank { "{}" }) }.getOrNull() ?: return null
        val x = (a.opt("x") as? Number)?.toFloat() ?: return null
        val y = (a.opt("y") as? Number)?.toFloat() ?: return null
        if (x.isNaN() || y.isNaN()) return null
        val key = WaitGate.previewKey(name, arguments)
        val warm = synchronized(this) {
            val w = warmFrame
            warmFrame = null
            w
        }
        val current = if (warm != null && warm.first == key) warm.second else screenshot() ?: return null
        if (current.width != before.width || current.height != before.height) return null
        if (current.width <= 0 || current.height <= 0) return null
        val w = before.width
        val h = before.height
        val cx = x.toInt().coerceIn(0, w - 1)
        val cy = y.toInt().coerceIn(0, h - 1)
        val p1 = IntArray(w * h)
        val p2 = IntArray(w * h)
        before.getPixels(p1, 0, w, 0, 0, w, h)
        current.getPixels(p2, 0, w, 0, 0, w, h)
        val b = TargetGuard.crop(p1, w, h, cx, cy) ?: return null
        val n = TargetGuard.crop(p2, w, h, cx, cy) ?: return null
        if (!TargetGuard.drifted(b, n)) return null
        OverlayLog.w("agent: target drift at ($cx,$cy) before $name")
        return JSONObject()
            .put("ok", false)
            .put("error", "target_changed")
            .put("detail", "点击处的画面和上一张截图不一致（列表滚动、加载中或被遮挡）。请先看新截图再决定，不要在旧坐标重试。")
    }

    /**
     * Our own activity shows a Stop button; letting the model tap it silently kills the session
     * (which looks like "user stopped"). Refuse to act on our own screen and tell the model why.
     */
    private fun guardSelfTap(name: String): JSONObject? {
        if (selfPackage.isBlank()) return null
        if (name !in SELF_BLOCKED) return null
        val fg = foregroundPackage()
        OverlayLog.i("agent: $name foreground='$fg' self='$selfPackage'")
        if (fg != selfPackage) return null
        OverlayLog.w("agent: refusing $name on our own screen")
        return JSONObject()
            .put("ok", false)
            .put("error", "own_screen")
            .put("detail", "WorkDive 自己的界面在前台，这里有停止按钮，不能点。请改用 open_app(package) 或在系统界面上操作。")
    }

    /**
     * Coarse identity of one tool call: models wobble the coordinates by a pixel or two, so
     * compare rounded values instead of the raw JSON string.
     */
    private fun actionSignature(name: String, arguments: String): String {
        val a = runCatching { JSONObject(arguments.ifBlank { "{}" }) }.getOrNull()
        if (a == null) return "$name:$arguments"
        fun n(k: String): String {
            val v = a.opt(k)
            val f = when (v) {
                is Number -> v.toFloat()
                is String -> v.trim().toFloatOrNull()
                else -> null
            }
            return f?.let { Math.round(it / 8f) * 8 }.toString()
        }
        return when (name) {
            "tap", "long_press" -> "$name:${n("x")},${n("y")}"
            "swipe" -> "swipe:${n("x1")},${n("y1")},${n("x2")},${n("y2")}"
            "press_key" -> "press_key:${a.optString("key").lowercase()}"
            "open_app" -> "open_app:${a.optString("app").ifEmpty { a.optString("name") }}"
            "scroll" -> "scroll:${a.optString("direction").lowercase()}:${n("distance")}"
            "input_text" -> "input_text:${a.optString("text")}"
            "wait" -> "wait:${a.optString("for")}:${a.optString("ms")}:${a.optString("max_ms")}"
            "task" -> "task:${a.optString("name")}:${a.optBoolean("lasting")}"
            "look_back" -> "look_back:${a.optString("seconds_ago")}"
            else -> "$name:$arguments"
        }
    }

    private fun error(msg: String) = JSONObject().put("ok", false).put("error", msg)

    companion object {
        /** Tools that act on whatever is on screen; unsafe while our own UI is in front. */
        private val SELF_BLOCKED = setOf("tap", "long_press", "swipe", "scroll", "press_key")

        /** Tools that never change the screen; excluded from the repeat-batch guard. */
        private val PASSIVE_TOOLS = setOf("task", "wait", "look_back")

        /** Function declarations sent to the model (OpenAI tools schema). */
        val tools: List<JSONObject> get() = listOf(
            tool("tap", "点按屏幕坐标（截图像素）", props("x" to "number", "y" to "number"), listOf("x", "y")),
            tool("long_press", "长按屏幕坐标", props("x" to "number", "y" to "number", "ms" to "number"), listOf("x", "y")),
            tool("swipe", "从一点滑到另一点", props("x1" to "number", "y1" to "number", "x2" to "number", "y2" to "number", "ms" to "number"), listOf("x1", "y1", "x2", "y2")),
            tool("input_text", "在当前输入框输入文字；整串一次传入（如算式或一段文字），不要逐字拆分", props("text" to "string"), listOf("text")),
            tool("press_key", "按键：back/home/recents/enter/backspace", props("key" to "string"), listOf("key")),
            tool("open_app", "打开应用（名称或包名）", props("app" to "string"), listOf("app")),
            tool("scroll", "滚动页面：direction=up/down", props("direction" to "string", "distance" to "number"), listOf("direction")),
            tool("task", "给当前任务起名并显示在首页；name 留空清除。lasting=true 表示任务持续存在直到用户结束。", props("name" to "string", "lasting" to "boolean"), emptyList()),
            tool("wait", "等待：毫秒数，或 for=screen（等画面稳定）/step（等用户亲手操作）/user（等用户说话或操作），max_ms 默认 8000", props("ms" to "number", "for" to "string", "max_ms" to "number"), emptyList()),
            tool("look_back", "查看最近 60 秒内的旧画面（仅用于对比，不能按旧坐标操作），seconds_ago 默认 5", props("seconds_ago" to "integer"), emptyList()),
        )

        private fun props(vararg entries: Pair<String, String>): JSONObject {
            val properties = JSONObject()
            for ((name, type) in entries) properties.put(name, JSONObject().put("type", type))
            return JSONObject().put("type", "object").put("properties", properties)
        }
        private fun tool(name: String, description: String, properties: JSONObject, required: List<String>): JSONObject =
            JSONObject().put("type", "function").put(
                "function", JSONObject()
                    .put("name", name)
                    .put("description", description)
                    .put("parameters", properties.put("required", JSONArray(required))),
            )
    }
}

/** Screenshot source: pulls the latest MediaProjection frame out of the capture session. */
fun interface ScreenshotSource {
    suspend fun capture(): Bitmap?
}
