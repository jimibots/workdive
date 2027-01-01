package com.workdive.overlay.voice

/**
 * Pure helpers shared by the wake-word feature and the unit tests on the JVM
 * (no Android framework classes here, so plain JUnit can cover them).
 */
object WakeWordLogic {
    /**
     * Whether a wake hit should start a turn: the agent is idle, the switch
     * is on and a word list exists. A running turn keeps the microphone, so a
     * wake word during a turn is ignored instead of interrupting it.
     */
    fun shouldStartTurn(enabled: Boolean, agentRunning: Boolean, micGranted: Boolean, words: List<String>): Boolean =
        enabled && micGranted && !agentRunning && words.isNotEmpty()

    /** Cycle through the three sensitivity presets: standard -> high -> low -> standard. */
    fun nextThreshold(current: Float): Float {
        val index = WakePrefs.thresholdIndex(current)
        val next = (index + 1) % WakePrefs.THRESHOLDS.size
        return WakePrefs.THRESHOLDS[next]
    }
}
