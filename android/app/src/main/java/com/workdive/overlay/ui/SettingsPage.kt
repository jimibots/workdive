package com.workdive.overlay.ui

import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.LinearLayout
import com.workdive.overlay.BuildConfig
import com.workdive.overlay.MainActivity
import com.workdive.overlay.OverlayLog
import com.workdive.overlay.voice.LocalAsr
import com.workdive.overlay.voice.SpeechModel
import com.workdive.overlay.voice.SpeechModelState
import com.workdive.overlay.voice.VoiceTest
import com.workdive.overlay.voice.VoiceInput
import com.workdive.overlay.voice.WakePrefs
import com.workdive.overlay.voice.KeywordWake
import com.workdive.overlay.service.WakeService
import com.workdive.overlay.Page
import com.workdive.overlay.agent.AgentSession
import com.workdive.overlay.agent.TurnControl
import com.workdive.overlay.input.WorkDiveAccessibilityService
import com.workdive.overlay.model.CostLedger
import com.workdive.overlay.model.ModelConfig
import com.workdive.overlay.model.Pricing
import com.workdive.overlay.model.ModelConfigStore
import com.workdive.overlay.model.SessionLogStore
import com.workdive.overlay.model.testModelConfig
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private fun LinearLayout.section(title: String) {
    put(context.label(title, 15, context.muted).apply { gravity = Gravity.START }, 26)
}

private fun LinearLayout.row(title: String, value: String = "", open: () -> Unit) {
    with(context) {
        put(stack(false).apply {
            action(radius = 12, click = open)
            minimumHeight = dp(60)
            setPadding(0, dp(8), 0, dp(8))
            put(label(title, 17).apply { gravity = Gravity.START }, w = 0, weight = 1f)
            if (value.isNotBlank()) put(label(value, 15, muted).apply {
                maxWidth = dp(resources.configuration.screenWidthDp.coerceAtMost(500) / 3)
            }, w = WRAP_CONTENT)
            put(icon(Glyph.NEXT).apply { alpha = .5f }, w = dp(26), h = dp(24))
        })
        put(View(this).apply { setBackgroundColor(edge) }, h = 1)
    }
}

private fun LinearLayout.field(title: String, placeholder: String, initial: String = "", secret: Boolean = false): EditText {
    section(title)
    return with(context) {
        EditText(this).apply {
            hint = placeholder
            contentDescription = title
            setText(initial)
            setTextColor(ink)
            setHintTextColor(muted)
            textSize = 16f
            inputType = if (secret) {
                InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            } else {
                InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            }
            imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or EditorInfo.IME_FLAG_NO_EXTRACT_UI
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
            isSaveEnabled = false
            setSingleLine()
            minimumHeight = dp(56)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            background = shape(soft, 16)
        }.also { put(it, 10) }
    }
}

fun MainActivity.settingsPage(page: Page) = stack().apply {
    gravity = Gravity.TOP
    val title = when (page) {
        Page.MODEL -> "模型配置"
        Page.SPEECH -> "语音识别"
        Page.WAKE -> "语音唤醒"
        Page.NETWORK -> "网络"
        Page.TOOLS -> "诊断与测试"
        Page.LOG -> "最近日志"
        Page.SESSION_LOG -> "会话记录"
        else -> "设置"
    }
    put(stack(false).apply {
        put(icon(Glyph.BACK, "返回") { back() }, w = dp(48), h = dp(48))
        put(label(title, 20, bold = true).apply { isAccessibilityHeading = true }, w = 0, weight = 1f)
        if (page == Page.SESSION_LOG) {
            put(label("清除", 16, alert, bold = true).apply {
                action(radius = 12) { clearSessionLogDialog() }
                gravity = Gravity.CENTER
                minimumHeight = dp(48)
                setPadding(dp(12), 0, dp(12), 0)
            }, w = WRAP_CONTENT, h = dp(48))
        } else {
            put(View(context), w = dp(48), h = dp(48))
        }
    })
    when (page) {
        Page.SETTINGS -> {
            section("使用偏好")
            val model = ModelConfigStore.load(this@settingsPage)
            row("模型配置", model.model.ifBlank { "未配置" }) { show(Page.MODEL) }
            row("语音识别", SpeechModel.label(SpeechModel.state.value)) { show(Page.SPEECH) }
            row("语音唤醒", if (WakePrefs.load(this@settingsPage).enabled) "已开启 · ${WakePrefs.load(this@settingsPage).word}" else "关闭") {
                show(Page.WAKE)
            }
            row("语音控制", if (AgentSession.state.value.running) "返回会话" else "开启") {
                show(Page.HOME)
                if (!AgentSession.state.value.running) beginVoice()
            }
            row("会话记录", sessionLogSummary()) { show(Page.SESSION_LOG) }
            row("用户操作时暂停", if (prefs.getBoolean("takeover_pauses", true)) "开" else "关") {
                val next = !prefs.getBoolean("takeover_pauses", true)
                prefs.edit().putBoolean("takeover_pauses", next).apply()
                TurnControl.enabled = next
                show(Page.SETTINGS)
            }
            row("重看新手引导") { startGuide() }
            section("系统权限")
            row("麦克风", if (hasMic()) "已允许" else "未允许") {
                open(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
            }
            row("无障碍服务", if (WorkDiveAccessibilityService.instance != null) "已连接" else "未连接") {
                open(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }
            row("通知", if (notificationsEnabled()) "已开启" else "已关闭") {
                open(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
            }
            section("高级")
            row("网络") { show(Page.NETWORK) }
            row("费用账本", spendSummary()) { spendDialog() }
            row("诊断与测试") { show(Page.TOOLS) }
            // Route the new page through the existing NETWORK/PAGE enum only; ledger opens as a dialog.
            section("关于")
            put(label("版本 ${BuildConfig.VERSION_NAME}", 15, muted).apply { gravity = Gravity.START }, 14)
        }
        Page.MODEL -> {
            val cfg = ModelConfigStore.load(this@settingsPage)
            put(label(
                "默认使用 DeepSeek 官方接口（api.deepseek.com），密钥默认为空，请填写你自己的 API 密钥。", 15, muted,
            ), 14)
            val endpoint = field("接口地址", "https://api.deepseek.com/chat/completions", cfg.endpoint)
            val model = field("模型 ID", "deepseek-chat", cfg.model)
            // Never echo a stored key back into the field: it stays blank unless you type a new one.
            val hasKey = cfg.apiKey.isNotBlank()
            val key = field(
                "API 密钥",
                if (hasKey) "已设置（留空则保持不变）" else "粘贴你的 API 密钥",
                "",
                secret = true,
            )
            put(label(
                if (hasKey) "密钥已保存在本机应用私有存储，界面上不回显；如需更换请直接输入新密钥。"
                else "密钥仅保存在本机应用私有存储，不会写入日志或分享给其他应用。",
                15, muted,
            ), 18)
            fun collect(): ModelConfig = ModelConfig(
                endpoint = endpoint.text.toString(),
                model = model.text.toString(),
                apiKey = ModelConfigStore.singleKey(key.text.toString())
                    .ifEmpty { if (hasKey) cfg.apiKey else "" },
            )
            put(button("保存", true) {
                val next = collect()
                if (!ModelConfigStore.validEndpoint(next.endpoint)) {
                    endpoint.error = "请输入有效的 http(s) 接口地址"
                    endpoint.requestFocus()
                } else if (next.model.trim().isEmpty()) {
                    model.error = "请输入模型 ID"
                    model.requestFocus()
                } else if (next.apiKey.isBlank()) {
                    key.error = "请输入 API 密钥"
                    key.requestFocus()
                } else if (ModelConfigStore.keyProblem(next) != null) {
                    val problem = ModelConfigStore.keyProblem(next)!!
                    if (problem.startsWith("接口地址")) {
                        endpoint.error = problem
                        endpoint.requestFocus()
                    } else if (problem.startsWith("模型 ID") && !problem.startsWith("模型 ID 过长")) {
                        model.error = problem
                        model.requestFocus()
                    } else {
                        key.error = problem
                        key.requestFocus()
                    }
                } else if (ModelConfigStore.save(this@settingsPage, next)) {
                    toast("已保存，下次执行生效")
                    key.setText("")
                    show(Page.MODEL)
                } else {
                    toast("保存失败，请检查输入")
                }
            }, 26)
            put(button("测试连接") {
                val next = collect()
                val problem = ModelConfigStore.keyProblem(next)
                if (problem != null) {
                    toast(problem)
                } else {
                    toast("正在测试连接…")
                    scope.launch {
                        val r = withContext(Dispatchers.IO) {
                            testModelConfig(next, prefs.getString("http_proxy", ""))
                        }
                        r.onSuccess { reply ->
                            AlertDialog.Builder(this@settingsPage)
                                .setTitle("连接成功")
                                .setMessage("模型返回：$reply")
                                .setPositiveButton("好", null).show()
                        }.onFailure { e ->
                            AlertDialog.Builder(this@settingsPage)
                                .setTitle("连接失败")
                                .setMessage(e.message?.take(300) ?: e.javaClass.simpleName)
                                .setPositiveButton("好", null).show()
                        }
                    }
                }
            }, 12)
            put(button("恢复默认") {
                AlertDialog.Builder(this@settingsPage)
                    .setTitle("恢复默认模型配置？")
                    .setMessage("将恢复为 DeepSeek 官方接口、deepseek-chat，并清空 API 密钥。")
                    .setNegativeButton("取消", null)
                    .setPositiveButton("恢复") { _, _ ->
                        ModelConfigStore.reset(this@settingsPage)
                        toast("已恢复默认配置")
                        show(Page.MODEL)
                    }.show()
            }, 12)
        }
        Page.SPEECH -> {
            val state = SpeechModel.state.value
            val ready = state is SpeechModelState.Ready
            put(label(
                "本机语音识别（SenseVoice-Small int8，约 ${SpeechModel.SIZE_LABEL}）不上传到云端。模型不随 APK 打包，安装后自动下载到应用私有存储，下载完即可离线识别；删除后可随时重新下载。",
                15, muted,
            ), 14)
            put(label("模型状态：${SpeechModel.label(state)}", 17, if (ready) ink else alert, bold = true), 18)
            when (state) {
                is SpeechModelState.Downloading -> {
                    val bar = android.widget.ProgressBar(
                        this@settingsPage, null, android.R.attr.progressBarStyleHorizontal,
                    ).apply {
                        max = 100
                        progress = state.percent
                        contentDescription = "模型下载进度 ${state.percent}%"
                    }
                    put(bar, 12)
                    put(label(
                        "已下载 ${state.done / (1024 * 1024)} MB / ${state.total / (1024 * 1024)} MB（可切换到其他页面，下载会在后台继续）",
                        14, muted,
                    ), 8)
                }
                is SpeechModelState.Failed -> put(label("失败原因：${state.reason}", 14, muted), 8)
                is SpeechModelState.Ready -> put(label(
                    "模型已下载，可在「诊断与测试 → 识别一段测试音频」自测，或直接回到首页说指令。",
                    14, muted,
                ), 8)
                is SpeechModelState.Missing -> put(label(
                    "尚未下载。首次安装后会自动开始下载，也可以点下方按钮手动开始/继续。",
                    14, muted,
                ), 8)
            }
            if (state is SpeechModelState.Downloading) {
                put(button("暂停下载") { SpeechModel.pause(); show(Page.SPEECH) }, 20)
            } else if (!ready) {
                put(button(if (state is SpeechModelState.Failed) "重试下载" else "下载模型", true) {
                    SpeechModel.start(this@settingsPage)
                    show(Page.SPEECH)
                }, 20)
            }
            if (ready || state is SpeechModelState.Failed || state is SpeechModelState.Missing) {
                if (ready) {
                    put(button("删除模型") {
                        AlertDialog.Builder(this@settingsPage)
                            .setTitle("删除语音模型？")
                            .setMessage("删除后语音指令不可用，需要重新下载 ${SpeechModel.SIZE_LABEL}。")
                            .setNegativeButton("取消", null)
                            .setPositiveButton("删除") { _, _ ->
                                SpeechModel.delete(this@settingsPage)
                                show(Page.SPEECH)
                            }.show()
                    }, 12)
                }
            }
            put(label(
                "下载源：魔搭 ModelScope（国内 CDN）优先，失败自动切换 hf-mirror.com / huggingface.co；4 路并发 + 断点续传，SHA-256 校验。",
                13, muted,
            ), 22)
        }
        Page.WAKE -> {
            val saved = WakePrefs.load(this@settingsPage)
            var word = saved.word
            var threshold = saved.threshold
            put(label(
                "开启后应用在后台常驻监听麦克风，只在本机识别「唤醒词」，不转写、不上传、不保存音频；听到唤醒词会自动开始听指令。常驻监听会增加耗电，不使用语音时建议关闭。",
                15, muted,
            ), 14)
            put(label("唤醒词（内置，点击切换）", 15, muted).apply { gravity = Gravity.START }, 18)
            var wordLabel = label("当前：$word", 17, ink, bold = true).apply { gravity = Gravity.START }
            put(wordLabel, 8)
            put(button("切换唤醒词", true) {
                val all = KeywordWake.BUILTIN.map { it.first }
                val idx = all.indexOfFirst { it.equals(word, ignoreCase = true) }
                word = all[(idx + 1) % all.size]
                wordLabel.text = "当前：$word"
            }, 12)
            put(label("灵敏度（误唤醒多就调低，叫不动就调高）", 15, muted).apply { gravity = Gravity.START }, 18)
            var sensLabel = label("当前：${WakePrefs.thresholdLabel(WakePrefs.thresholdIndex(threshold))}", 17, ink, bold = true).apply { gravity = Gravity.START }
            put(sensLabel, 8)
            put(button("切换灵敏度", true) {
                threshold = com.workdive.overlay.voice.WakeWordLogic.nextThreshold(threshold)
                sensLabel.text = "当前：${WakePrefs.thresholdLabel(WakePrefs.thresholdIndex(threshold))}"
            }, 12)
            put(button(if (saved.enabled) "关闭语音唤醒" else "开启语音唤醒", !saved.enabled) {
                if (!saved.enabled && !VoiceInput.hasMicPermission(this@settingsPage)) {
                    toast("请先允许使用麦克风")
                    requestMics()
                    return@button
                }
                val next = WakePrefs.Settings(!saved.enabled, word, threshold)
                WakePrefs.save(this@settingsPage, next)
                if (next.enabled) WakeService.start(this@settingsPage) else WakeService.stop(this@settingsPage)
                show(Page.WAKE)
            }, 22)
            put(label(
                "模型已内置于应用（约 5.5 MB），无需下载；唤醒前任何音频都不会写入磁盘或离开本机。",
                13, muted,
            ), 20)
        }
        Page.NETWORK -> {
            val proxy = field("HTTP 代理（可选）", "留空使用系统网络", prefs.getString("http_proxy", "").orEmpty())
            put(label("仅用于模型接口连接，如 127.0.0.1:7890。", 16, muted), 18)
            fun save(value: String) {
                prefs.edit().putString("http_proxy", value).apply()
                toast(if (value.isEmpty()) "已恢复系统网络" else "已保存，下次执行生效")
                back()
            }
            put(button("保存", true) {
                val value = proxy.text.toString().trim()
                if (validProxy(value)) save(value)
                else {
                    proxy.error = "请输入有效的 HTTP 代理地址，如 127.0.0.1:7890"
                    proxy.requestFocus()
                }
            }, 30)
            put(button("清除代理") { save("") }, 12)
        }
        Page.TOOLS -> {
            section("语音识别（本地）")
            row("模型状态", LocalAsr.describe(this@settingsPage)) { show(Page.SPEECH) }
            row("模拟听写显示") {
                // Exercises the home screen's dictation UI without a microphone.
                scope.launch {
                    AgentSession.listening()
                    for ((text, level) in listOf("打开" to 0.3f, "打开设置" to 0.7f, "打开设置页面" to 0.5f)) {
                        AgentSession.transcript(text)
                        AgentSession.level(level)
                        kotlinx.coroutines.delay(500)
                    }
                    AgentSession.level(0f)
                    kotlinx.coroutines.delay(600)
                    show(Page.HOME)
                }
            }
            row("识别一段测试音频") {
                if (!LocalAsr.isReady(this@settingsPage) && !LocalAsr.isLoaded()) {
                    toast("请先下载语音模型")
                    show(Page.SPEECH)
                    return@row
                }
                toast("正在识别…")
                scope.launch {
                    val r = withContext(Dispatchers.IO) { VoiceTest.recognizeSample(this@settingsPage) }
                    AlertDialog.Builder(this@settingsPage)
                        .setTitle(if (r.second == null) "识别结果" else "识别失败")
                        .setMessage(r.second ?: r.first)
                        .setPositiveButton("好", null)
                        .show()
                }
            }
            section("屏幕截图")
            row("保存当前画面") { confirmSnapshot() }
            row("防截屏测试") { open(Intent(context, SecureTestActivity::class.java)) }
            section("无障碍")
            val input = field("中文输入测试", "测试文字会出现在这里")
            input.inputType = InputType.TYPE_CLASS_TEXT
            row("输入「你好，WorkDive」") {
                input.requestFocus()
                input.postDelayed({
                    val svc = WorkDiveAccessibilityService.instance
                    if (svc == null) toast("请先开启无障碍服务") else svc.typeText("你好，WorkDive")
                }, 250)
            }
            row("最近日志") { show(Page.LOG) }
        }
        Page.SESSION_LOG -> {
            val entries = sessionLog().entries()
            if (entries.isEmpty()) {
                put(label("暂无会话记录", 16, muted).apply { gravity = Gravity.START }, 24)
            } else {
                // Newest first: the most recent command is the one being looked for.
                for (e in entries.reversed()) {
                    val row = stack().apply {
                        setPadding(0, dp(8), 0, dp(8))
                        put(stack(false).apply {
                            put(label(if (e.voice) "语音" else "文字", 13, if (e.voice) alert else muted, bold = true), w = WRAP_CONTENT)
                            put(label(clockTime(e.atMs), 13, muted), w = WRAP_CONTENT, start = 8)
                        })
                        put(label(e.text, 17, ink).apply {
                            maxLines = 4
                            setTextIsSelectable(false)
                        }, 4)
                    }
                    put(row, 10)
                    put(View(context).apply { setBackgroundColor(edge) }, h = 1)
                }
            }
        }
        Page.LOG -> {
            // Prefer the durable file so a restarted process still shows the last session.
            val lines = OverlayLog.fileTail(60).ifEmpty { OverlayLog.snapshot().takeLast(60) }
            put(label(lines.reversed().joinToString("\n"), 13, muted).apply { gravity = Gravity.START }, 22)
        }
        else -> error("Unexpected settings page")
    }
}

private fun MainActivity.sessionLog(): SessionLogStore =
    SessionLogStore(java.io.File(filesDir, SessionLogStore.FILE_NAME))

private fun MainActivity.sessionLogSummary(): String {
    val n = sessionLog().entries().size
    return if (n == 0) "暂无记录" else "$n 条"
}

private fun MainActivity.clearSessionLogDialog() {
    AlertDialog.Builder(this)
        .setTitle("清除会话记录？")
        .setMessage("会删除本机保存的全部文字输入与语音转写记录，无法恢复。")
        .setNegativeButton("取消", null)
        .setPositiveButton("清除") { _, _ ->
            sessionLog().clear()
            toast("已清除会话记录")
            show(Page.SESSION_LOG)
        }
        .show()
}

private fun clockTime(atMs: Long): String {
    val d = java.util.Date(atMs)
    return java.text.SimpleDateFormat("HH:mm", java.util.Locale.getDefault()).format(d)
}

private fun MainActivity.ledger(): CostLedger =
    CostLedger(java.io.File(java.io.File(filesDir, CostLedger.DIR_NAME), CostLedger.FILE_NAME))

private fun MainActivity.spendSummary(): String {
    val s = ledger().summary(System.currentTimeMillis())
    val daily = prefs.getLong("max_daily_micro_usd", 0L)
    val out = "今日 ${Pricing.formatUsd(s.todayMicroUsd)}" + if (daily > 0) " / 上限 ${Pricing.formatUsd(daily)}" else ""
    return out
}

/** Today's and lifetime spend from the ledger, with editable daily/total caps (micro-USD). */
private fun MainActivity.spendDialog() {
    val ledger = ledger()
    val now = System.currentTimeMillis()
    val s = ledger.summary(now)
    val daily = prefs.getLong("max_daily_micro_usd", 0L)
    val total = prefs.getLong("max_total_micro_usd", 0L)
    val message = buildString {
        append("今日：${Pricing.formatUsd(s.todayMicroUsd)}（上限 ${if (daily > 0) Pricing.formatUsd(daily) else "未设置"}）\n")
        append("累计：${Pricing.formatUsd(s.totalMicroUsd)}（上限 ${if (total > 0) Pricing.formatUsd(total) else "未设置"}）\n")
        append("共 ${s.calls} 次调用")
        if (s.unknownCalls > 0) append("，其中 ${s.unknownCalls} 次模型不在内置价目表，按最贵已公布资费估价")
        append("；DeepSeek 工作日 01–04、06–10 UTC 按双倍计价。")
    }
    AlertDialog.Builder(this)
        .setTitle("费用账本")
        .setMessage(message)
        .setPositiveButton("设置上限") { _, _ -> spendLimitsDialog() }
        .setNeutralButton("清空账本") { _, _ ->
            AlertDialog.Builder(this)
                .setTitle("清空费用账本？")
                .setMessage("会删除历史花费记录，日/累计上限将从零重新计算。")
                .setNegativeButton("取消", null)
                .setPositiveButton("清空") { _, _ -> ledger.clear(); toast("已清空") }
                .show()
        }
        .setNegativeButton("关闭", null)
        .show()
}

private fun MainActivity.spendLimitsDialog() {
    val inputs = stack().apply {
        setPadding(dp(20), dp(8), dp(20), 0)
    }
    fun usdField(title: String, current: Long): EditText {
        return EditText(this).apply {
            hint = title
            contentDescription = title
            setText(if (current > 0) "%.4f".format(current / 1_000_000.0) else "")
            textSize = 16f
            inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_FLAG_DECIMAL
            isSingleLine = true
        }.also { inputs.addView(it) }
    }
    val dailyField = usdField("每日上限（美元，留空不限）", prefs.getLong("max_daily_micro_usd", 0L))
    val totalField = usdField("累计上限（美元，留空不限）", prefs.getLong("max_total_micro_usd", 0L))
    AlertDialog.Builder(this)
        .setTitle("设置花费上限")
        .setMessage("单位美元，如 1.5；留空表示不限。达到上限后下一次模型调用会被拒绝。")
        .setView(inputs)
        .setPositiveButton("保存") { _, _ ->
            fun parse(field: EditText): Long? {
                val v = field.text.toString().trim().toDoubleOrNull() ?: return if (field.text.isBlank()) 0L else null
                if (v < 0) return null
                return (v * 1_000_000).toLong()
            }
            val d = parse(dailyField)
            val t = parse(totalField)
            if (d == null || t == null) {
                toast("请输入有效的金额")
            } else {
                prefs.edit().putLong("max_daily_micro_usd", d).putLong("max_total_micro_usd", t).apply()
                toast("已保存，下次执行生效")
            }
        }
        .setNegativeButton("取消", null)
        .show()
}

private fun validProxy(raw: String): Boolean {
    if (raw.isBlank()) return true
    return runCatching {
        val uri = java.net.URI(if (raw.contains("://")) raw else "http://$raw")
        uri.host != null && uri.rawUserInfo == null && uri.rawQuery == null
    }.getOrDefault(false)
}

private fun MainActivity.notificationsEnabled(): Boolean {
    val nm = getSystemService(android.app.NotificationManager::class.java)
    return nm.areNotificationsEnabled()
}

fun android.app.Activity.confirmSnapshot() {
    if (WorkDiveAccessibilityService.instance == null) {
        android.widget.Toast.makeText(this, "请先开启无障碍服务", android.widget.Toast.LENGTH_SHORT).show()
        return
    }
    AlertDialog.Builder(this).setTitle("将画面保存到本机？")
        .setMessage("请先确认画面中没有敏感信息。")
        .setPositiveButton("保存") { _, _ ->
            val app = this.applicationContext
            Thread {
                val name = com.workdive.overlay.service.ScreenCapture.saveSnapshot(app)
                runOnUiThread {
                    android.widget.Toast.makeText(
                        this,
                        if (name == null) "截图失败，请稍后重试" else "已保存：$name",
                        android.widget.Toast.LENGTH_SHORT,
                    ).show()
                }
            }.start()
        }
        .setNegativeButton("取消", null).show()
}
