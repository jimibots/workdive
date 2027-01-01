package com.workdive.overlay.voice

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Single source of truth for voice wake-up across services and the UI.
 *
 * Only one component may hold the microphone at a time: the wake service
 * (`WakeService`) when the user is idle and armed, or the agent (`AgentService`)
 * while a turn runs. [armed] is the user's preference and survives restarts;
 * [listening] is the transient "a wake word just hit, command window open"
 * flag the home screen shows.
 */
object WakeState {
    private val _armed = MutableStateFlow(false)
    val armed: StateFlow<Boolean> = _armed.asStateFlow()

    private val _listening = MutableStateFlow(false)
    val listening: StateFlow<Boolean> = _listening.asStateFlow()

    /** Last wake word heard, for the notification/home subtitle. */
    private val _heard = MutableStateFlow("")
    val heard: StateFlow<String> = _heard.asStateFlow()

    @Volatile
    var armedWords: List<String> = emptyList()

    @Volatile
    var threshold: Float = 0.25f

    fun setArmed(armed: Boolean) {
        _armed.value = armed
    }

    fun setListening(listening: Boolean) {
        _listening.value = listening
    }

    fun setHeard(word: String) {
        _heard.value = word
    }

    val firstWord: String
        get() = armedWords.firstOrNull()?.let { KeywordWake.displayName(it) } ?: "你好小迪"
}
