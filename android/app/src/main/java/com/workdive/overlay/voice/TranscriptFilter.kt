package com.workdive.overlay.voice

/**
 * Rejects transcripts that carry no instruction.
 *
 * SenseVoice (and Whisper on the desktop side) hallucinate punctuation-only text such as "。"
 * plus short fillers like "okay", "okey", "yes", "thank you" when the microphone only picked
 * up noise, a breath, or a room sound. Those must neither show up as live captions nor be
 * submitted as an instruction. Only stop/cancel words are allowed to be short.
 */
object TranscriptFilter {
    private val CONTROL_WORDS = setOf(
        "stop", "emergency stop",
        "停止", "停",
        "стоп", "остановись", "экстренная остановка",
        "cancel", "取消", "отмена", "отмени", "отменить",
    )

    private val FILLER_WORDS = setOf(
        "ok", "okay", "okey", "okey dokey", "okeydokey", "okok",
        "yes", "yeah", "yep", "yup", "no", "nope", "nah",
        "uh", "um", "hmm", "hm", "mm", "mmm", "ah", "oh", "eh",
        "bye", "goodbye", "thanks", "thank you", "thank you very much",
        "hello", "hi", "hey", "the", "you", "so", "and", "i", "it", "a",
        "test", "testing",
        "你好", "您好", "喂", "嗯", "嗯嗯", "啊", "啊啊", "呃", "哦", "哦哦", "噢",
        "好", "好的", "好吧", "好好", "是", "是的", "是是", "对", "对的", "行", "可以",
        "谢谢", "谢谢你", "谢谢大家", "再见", "拜拜", "测试",
        "字幕", "字幕由", "谢谢观看", "谢谢收看", "感谢观看", "请不吝点赞", "点赞", "订阅", "转发",
        "да", "нет", "привет", "спасибо", "хорошо", "ладно", "угу",
    )

    /** Normalised form: lowercase, alphanumeric only, words joined by single spaces. */
    fun normalize(text: String): String {
        val out = StringBuilder()
        var pendingSpace = false
        for (ch in text.lowercase()) {
            if (ch.isLetterOrDigit()) {
                if (pendingSpace && out.isNotEmpty()) out.append(' ')
                pendingSpace = false
                out.append(ch)
            } else if (ch.isWhitespace()) {
                pendingSpace = true
            }
        }
        return out.toString()
    }

    /**
     * Whether [text] is worth showing or acting on. At least two alphanumeric characters are
     * required after trimming punctuation, except for the stop/cancel vocabulary.
     */
    fun meaningful(text: String): Boolean {
        val normalized = normalize(text)
        if (normalized.isEmpty()) return false
        val compact = normalized.replace(" ", "")
        if (normalized in CONTROL_WORDS || compact in CONTROL_WORDS) return true
        if (normalized in FILLER_WORDS || compact in FILLER_WORDS) return false
        return compact.length > 1
    }
}
