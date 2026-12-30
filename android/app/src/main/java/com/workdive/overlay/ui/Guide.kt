package com.workdive.overlay.ui

import android.content.Context
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT

/** First-launch guide; shows the active model and entry to edit it in settings. */
fun Context.guide(
    model: String,
    next: () -> Unit,
    finish: () -> Unit,
    onEditModel: () -> Unit,
) = stack().apply {
    put(stack(false).apply {
        put(label("WorkDive", 21, bold = true).apply { gravity = Gravity.START }, w = 0, weight = 1f)
        put(label("稍后", 16, muted).apply { action(click = finish) }, w = WRAP_CONTENT)
    })
    put(View(context), h = dp(20), weight = 1f)
    put(Brand(context, true), h = dp(if (resources.configuration.screenHeightDp < 510) 136 else 218))
    put(label("打开，直接说", 30, bold = true), 22)
    put(label("每次说一句话或输入指令，模型查看截图后按指令操作手机。语音指令会发送到所配置的模型接口。", 16, muted), 16)
    put(label("在通知里可以随时停止。", 15, muted), 14)
    put(stack(false).apply {
        put(label("当前模型：$model", 15, muted).apply { gravity = Gravity.START }, w = 0, weight = 1f)
        put(label("修改", 16).apply { action { onEditModel() } }, w = WRAP_CONTENT)
    }, 20)
    put(View(context), h = dp(32), weight = 1.6f)
    put(button("开启语音控制", true, next))
}
