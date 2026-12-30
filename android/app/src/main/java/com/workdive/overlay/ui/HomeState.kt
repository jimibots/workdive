package com.workdive.overlay.ui

import com.workdive.overlay.agent.AgentSnapshot

enum class SessionStatus(val label: String) {
    DISCONNECTED("未连接"), RUNNING("执行中"), ERROR("已中断"),
}

enum class Step(val title: String, val action: String) {
    MIC("允许使用麦克风", "授权麦克风"),
    ACCESS("开启操作助手", "开启无障碍服务"),
    READY("随时开口", "开启语音控制"),
    RUNNING("正在执行", "停止"),
    PAUSED("已暂停", "继续"),
    RETRY("上次中断", "重新开始"),
}

/** Home screen step derived from permissions and the agent state. */
fun nextStep(
    mic: Boolean,
    access: Boolean,
    running: Boolean,
    error: String,
    paused: Boolean = false,
): Step = when {
    running && paused -> Step.PAUSED
    running -> Step.RUNNING
    !mic -> Step.MIC
    !access -> Step.ACCESS
    error.isNotEmpty() -> Step.RETRY
    else -> Step.READY
}

fun agentErrorText(snapshot: AgentSnapshot): String =
    snapshot.error.ifEmpty { "上次执行中断" }
