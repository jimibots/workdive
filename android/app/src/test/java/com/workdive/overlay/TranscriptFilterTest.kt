package com.workdive.overlay

import com.workdive.overlay.voice.TranscriptFilter
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Noise-only recordings must not turn into captions or instructions. */
class TranscriptFilterTest {
    @Test
    fun punctuationOnlyAndFillerWordsAreRejected() {
        for (text in listOf(
            "", " ", "。", ".", "…", "，。！",
            "okay", "Okay.", "okey", "ok", "yes", "Yes!", "no",
            "hmm", "Thank you.", "谢谢", "嗯", "好的", "你", "o k a y",
        )) {
            assertFalse("expected rejected: [$text]", TranscriptFilter.meaningful(text))
        }
    }

    @Test
    fun realCommandsAndStopWordsSurvive() {
        for (text in listOf(
            "打开设置", "open settings", "点击保存",
            "停", "停止", "stop", "取消", "cancel", "Dive, hello",
            "打开 Wi-Fi 开关",
        )) {
            assertTrue("expected kept: [$text]", TranscriptFilter.meaningful(text))
        }
    }
}
