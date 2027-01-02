package com.workdive.overlay

import com.workdive.overlay.voice.KeywordWake
import com.workdive.overlay.voice.WakePrefs
import com.workdive.overlay.voice.WakeWordLogic
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Built-in wake words, keyword file format and the turn-gating rule. */
class WakeWordTest {
    @Test
    fun builtinWordsProduceTokenAndDisplayLines() {
        val words = KeywordWake.BUILTIN.map { it.first }
        val lines = KeywordWake.keywordLines(words)
        assertNotNull(lines)
        val rows = lines!!.trim().lines()
        assertEquals(KeywordWake.BUILTIN.size, rows.size)
        for (row in rows) {
            val (tokens, display) = row.split("@", limit = 2).let { it[0] to it[1] }
            assertTrue("tokens missing in [$row]", tokens.trim().isNotEmpty())
            assertTrue("display missing in [$row]", display.trim().isNotEmpty())
        }
    }

    @Test
    fun unknownWordsAndEmptyListsAreRefused() {
        assertNull(KeywordWake.keywordLines(emptyList()))
        assertNull(KeywordWake.keywordLines(listOf("not a wake word")))
        assertTrue(KeywordWake.isBuiltin("你好小迪"))
        assertTrue(KeywordWake.isBuiltin("hey dive"))
        assertFalse(KeywordWake.isBuiltin("你好世界"))
        assertEquals("Hey Dive", KeywordWake.displayName("HEY DIVE"))
    }

    @Test
    fun duplicateWordsCollapseToOneLine() {
        val lines = KeywordWake.keywordLines(listOf("你好小迪", "你好小迪"))
        assertEquals(1, lines!!.trim().lines().size)
    }

    @Test
    fun turnStartsOnlyWhenIdleWithPermissionAndWords() {
        assertTrue(WakeWordLogic.shouldStartTurn(true, false, true, listOf("你好小迪")))
        // A running turn keeps the microphone: wake must not interrupt it.
        assertFalse(WakeWordLogic.shouldStartTurn(true, true, true, listOf("你好小迪")))
        assertFalse(WakeWordLogic.shouldStartTurn(false, false, true, listOf("你好小迪")))
        assertFalse(WakeWordLogic.shouldStartTurn(true, false, false, listOf("你好小迪")))
        assertFalse(WakeWordLogic.shouldStartTurn(true, false, true, emptyList()))
    }

    @Test
    fun wakeUpStaysPausedEvenWhenTheStoredSwitchSaysOn() {
        // Voice wake-up is paused: a preference saved as enabled never arms
        // the listener until the pause is lifted.
        assertTrue(WakePrefs.PAUSED)
        assertFalse(WakePrefs.effectiveEnabled(true))
        assertFalse(WakePrefs.effectiveEnabled(false))
    }

    @Test
    fun sensitivityPresetsCycleStandardHighLow() {
        // THRESHOLDS = standard 0.25, high 0.18, low 0.35.
        assertEquals(0.18f, WakeWordLogic.nextThreshold(WakePrefs.DEFAULT_THRESHOLD), 0f)
        assertEquals(0.35f, WakeWordLogic.nextThreshold(0.18f), 0f)
        assertEquals(0.25f, WakeWordLogic.nextThreshold(0.35f), 0f)
        assertEquals(0, WakePrefs.thresholdIndex(0.25f))
        assertEquals(1, WakePrefs.thresholdIndex(0.18f))
        assertEquals(2, WakePrefs.thresholdIndex(0.35f))
    }
}
