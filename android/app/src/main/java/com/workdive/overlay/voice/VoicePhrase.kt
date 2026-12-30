package com.workdive.overlay.voice

/**
 * Local, model-free checks for short spoken control words.
 *
 * "停", "取消" must act instantly and must never cost a model call. Matching is on the whole
 * cleaned utterance only: a sentence that merely contains the word ("取消订阅后打开设置") is
 * a real command and is left to the agent.
 */
object VoicePhrase {
    enum class Control { NONE, STOP, CANCEL }

    private fun clean(text: String): String =
        text.lowercase().filter { it.isLetterOrDigit() }

    /** The whole utterance is only a stop or cancel word. */
    fun control(text: String): Control {
        val c = clean(text)
        if (c.isEmpty()) return Control.NONE
        if (c in STOP_WORDS) return Control.STOP
        if (c in CANCEL_WORDS) return Control.CANCEL
        return Control.NONE
    }

    private val STOP_WORDS = setOf(
        "停", "停停", "停下", "停下来", "停止", "停一下", "别动", "快停", "住手", "先停", "先停下",
        "stop", "stopit", "stopnow", "stopplease", "pleasestop", "stopstop", "emergencystop",
    )

    private val CANCEL_WORDS = setOf(
        "取消", "算了", "不用了", "不要了", "先不用了", "算了不用了",
        "cancel", "cancelthat", "nevermind", "nevermindthat", "forgetit",
    )
}
