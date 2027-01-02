package com.workdive.overlay.voice

import android.content.Context

/**
 * Wake-word preferences in the app's private SharedPreferences (the same
 * `workdive_prefs` file the settings page uses). Kept separate from the model
 * config so a wake toggle does not rewrite credentials.
 */
object WakePrefs {
    private const val FILE = "workdive_prefs"
    private const val KEY_ENABLED = "wake_enabled"
    private const val KEY_WORD = "wake_word"
    private const val KEY_THRESHOLD = "wake_threshold"

    data class Settings(val enabled: Boolean, val word: String, val threshold: Float)

    /**
     * Voice wake-up is paused in this release. The stored switches and the
     * service code remain for when it comes back, but [effectiveEnabled] is
     * always false so nothing arms the microphone listener.
     */
    const val PAUSED = true

    fun effectiveEnabled(stored: Boolean): Boolean = !PAUSED && stored

    /** The default word when the user has never picked one. */
    const val DEFAULT_WORD = "你好小迪"
    const val DEFAULT_THRESHOLD = 0.25f

    /** Presets the settings page cycles through (label follows threshold). */
    val THRESHOLDS = listOf(0.25f, 0.18f, 0.35f)

    /**
     * Voice wake-up is paused in this release: the stored preference still
     * parses (word and sensitivity survive), but [Settings.enabled] is always
     * false so nothing arms the microphone listener.
     */
    fun load(context: Context): Settings {
        val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
        val word = prefs.getString(KEY_WORD, DEFAULT_WORD)?.takeIf { KeywordWake.isBuiltin(it) } ?: DEFAULT_WORD
        val threshold = prefs.getFloat(KEY_THRESHOLD, DEFAULT_THRESHOLD)
            .takeIf { it in 0.05f..0.95f } ?: DEFAULT_THRESHOLD
        return Settings(false, word, threshold)
    }

    fun save(context: Context, settings: Settings) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putBoolean(KEY_ENABLED, settings.enabled)
            .putString(KEY_WORD, settings.word)
            .putFloat(KEY_THRESHOLD, settings.threshold)
            .apply()
        WakeState.armedWords = listOf(settings.word)
        WakeState.threshold = settings.threshold
        WakeState.setArmed(effectiveEnabled(settings.enabled) && VoiceInput.hasMicPermission(context))
    }

    fun thresholdIndex(threshold: Float): Int = when {
        threshold <= 0.205f -> 1
        threshold >= 0.295f -> 2
        else -> 0
    }

    fun thresholdLabel(index: Int): String = when (index) {
        1 -> "高"
        2 -> "低"
        else -> "标准"
    }
}
