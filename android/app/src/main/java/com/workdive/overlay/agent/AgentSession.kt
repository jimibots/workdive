package com.workdive.overlay.agent

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Live status of the on-device agent loop, observed by the home page. */
data class AgentSnapshot(
    val running: Boolean = false,
    val status: String = "就绪",
    val result: String = "",
    val error: String = "",
    val step: Int = 0,
    val maxSteps: Int = 0,
    val model: String = "",
    /** Live text while dictating, so the user sees recognition working. */
    val transcript: String = "",
    /** True while the microphone is open. */
    val listening: Boolean = false,
    /** The instruction the session is running (spoken or typed), kept for display. */
    val instruction: String = "",
    /** 0..1 microphone level while listening, so the user can tell it is recording. */
    val level: Float = 0f,
    /** True while a running turn is paused waiting for the operator to resume. */
    val paused: Boolean = false,
    /** Why the turn paused (touch, key press, screen off, back in the app). */
    val pauseReason: String = "",
    /** Task name set by the model's `task` tool; empty when unnamed. */
    val task: String = "",
    /** True when the named task outlives the turn that named it. */
    val taskLasting: Boolean = false,
    /** Partial assistant text while a streamed reply is arriving. */
    val streamText: String = "",
)

object AgentSession {
    private val _state = MutableStateFlow(AgentSnapshot())
    val state: StateFlow<AgentSnapshot> = _state.asStateFlow()

    fun update(transform: (AgentSnapshot) -> AgentSnapshot) {
        _state.value = transform(_state.value)
    }

    fun start(model: String, maxSteps: Int) = update {
        it.copy(
            running = true, status = "正在查看屏幕…", result = "", error = "", step = 0, maxSteps = maxSteps,
            model = model, paused = false, pauseReason = "", streamText = "",
        )
    }

    fun step(step: Int, status: String) = update { it.copy(step = step, status = status, listening = false) }

    /** Microphone is open; show what has been recognised so far. */
    fun listening(status: String = "请说出你的指令…") = update {
        it.copy(running = true, listening = true, status = status, transcript = "", error = "")
    }

    /** Interim transcript while dictating; the level keeps ticking so the meter does not blink. */
    fun transcript(text: String) = update { it.copy(transcript = text) }

    /** Live microphone level; kept out of the text fields so redraws stay cheap. */
    fun level(value: Float) = update { it.copy(level = value) }

    /** Recognition finished: freeze the text so it stays visible while the agent runs. */
    fun heard(instruction: String) = update {
        it.copy(listening = false, transcript = "", instruction = instruction, status = "正在查看屏幕…")
    }

    /** A new instruction is about to run: reset the run fields but keep a lasting task. */
    fun prepare(model: String) = update {
        it.copy(
            running = false, status = "就绪", result = "", error = "", step = 0, maxSteps = 0, model = model,
            listening = false, transcript = "", paused = false, pauseReason = "", streamText = "",
        )
    }

    fun paused(reason: String) = update {
        it.copy(paused = true, pauseReason = reason, status = "已暂停（$reason）")
    }

    fun resumed() = update { it.copy(paused = false, pauseReason = "", status = "继续执行…") }

    /** Streamed assistant text so far, trimmed so the snapshot stays small. */
    fun stream(text: String) = update { it.copy(streamText = text.takeLast(200)) }

    /** `task` tool: name (or clear with null/blank) the current task. */
    fun setTask(name: String?, lasting: Boolean) = update {
        val clean = name?.trim().orEmpty()
        if (clean.isEmpty()) it.copy(task = "", taskLasting = false)
        else it.copy(task = clean, taskLasting = lasting)
    }

    fun finish(result: String, model: String) = update {
        val keep = it.taskLasting && it.task.isNotEmpty()
        AgentSnapshot(
            running = false, status = "已完成", result = result, error = "", step = it.step, maxSteps = it.maxSteps,
            model = model, task = if (keep) it.task else "", taskLasting = keep,
        )
    }

    fun fail(error: String, model: String) = update {
        val keep = it.taskLasting && it.task.isNotEmpty()
        AgentSnapshot(
            running = false, status = "已中断", result = "", error = error, step = it.step, maxSteps = it.maxSteps,
            model = model, task = if (keep) it.task else "", taskLasting = keep,
        )
    }

    /** User stop / idle: ends the turn and any lasting task. */
    fun idle(model: String = _state.value.model) = update {
        AgentSnapshot(running = false, status = "就绪", result = "", error = "", step = 0, maxSteps = 0, model = model)
    }
}
