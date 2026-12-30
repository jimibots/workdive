package com.workdive.overlay

import com.workdive.overlay.voice.SpeechModel
import com.workdive.overlay.voice.SpeechModelState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The SenseVoice checkpoint is downloaded after install; its state feeds the Settings page. */
class SpeechModelTest {
    @Test
    fun stateLabelsDescribeDownloadAndReadiness() {
        assertEquals("未下载", SpeechModel.label(SpeechModelState.Missing))
        assertEquals("已下载", SpeechModel.label(SpeechModelState.Ready))
        assertEquals("下载中 12%", SpeechModel.label(SpeechModelState.Downloading(12, 100)))
        assertEquals("下载失败", SpeechModel.label(SpeechModelState.Failed("网络不可用")))
    }

    @Test
    fun percentIsClampedAndSafeWithoutATotal() {
        assertEquals(0, SpeechModelState.Downloading(0, 0).percent)
        assertEquals(50, SpeechModelState.Downloading(50, 100).percent)
        assertEquals(100, SpeechModelState.Downloading(200, 100).percent)
    }

    @Test
    fun totalIsModelPlusTokensAndSourcesStartDomestically() {
        assertEquals(239_233_841L + 315_894L, SpeechModel.TOTAL_BYTES)
        assertEquals(3, SpeechModel.SOURCES.size)
        // Domestic CDN first, then the two Hugging Face mirrors.
        assertTrue(SpeechModel.SOURCES[0].startsWith("https://www.modelscope.cn/"))
        assertTrue(SpeechModel.SOURCES[1].startsWith("https://hf-mirror.com/"))
        assertTrue(SpeechModel.SOURCES[2].startsWith("https://huggingface.co/"))
        // The two HF sources share one repo path; ModelScope serves the same files.
        assertEquals(
            SpeechModel.SOURCES[1].substringAfter("hf-mirror.com"),
            SpeechModel.SOURCES[2].substringAfter("huggingface.co"),
        )
        assertTrue(SpeechModel.SOURCES[0].endsWith("/pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue/resolve/master"))
    }
}
