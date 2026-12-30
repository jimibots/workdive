package com.workdive.overlay

import com.workdive.overlay.voice.VoicePhrase
import com.workdive.overlay.voice.VoicePhrase.Control
import org.junit.Assert.assertEquals
import org.junit.Test

/** Short spoken control words act locally; sentences that merely contain them do not. */
class VoicePhraseTest {
    @Test
    fun wholeUtteranceStopAndCancelWordsAreRecognised() {
        for (text in listOf("停", "停止", "停一下", "别动", "停。", "Stop!", "stop now", "emergencystop")) {
            assertEquals("expected STOP for [$text]", Control.STOP, VoicePhrase.control(text))
        }
        for (text in listOf("取消", "算了", "不用了", "取消。", "Cancel", "never mind", "forget it")) {
            assertEquals("expected CANCEL for [$text]", Control.CANCEL, VoicePhrase.control(text))
        }
    }

    @Test
    fun sentencesContainingTheWordAreLeftToTheAgent() {
        for (text in listOf(
            "取消订阅后打开设置", "打开 Wi-Fi 开关", "停用蓝牙", "stop the music then open settings",
            "取消这个订单并把地址改成公司", "",
        )) {
            assertEquals("expected NONE for [$text]", Control.NONE, VoicePhrase.control(text))
        }
    }
}
