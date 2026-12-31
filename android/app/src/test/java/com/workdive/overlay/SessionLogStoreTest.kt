package com.workdive.overlay

import com.workdive.overlay.model.SessionLogStore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.file.Files

class SessionLogStoreTest {
    @Test
    fun recordsTextAndVoiceEntriesAndClearEmptiesThem() {
        val dir = Files.createTempDirectory("session-log-test").toFile()
        val file = File(dir, SessionLogStore.FILE_NAME)
        val store = SessionLogStore(file)
        store.record(voice = false, text = "打开设置", atMs = 1_000L)
        store.record(voice = true, text = "scroll down", atMs = 2_000L)
        store.record(voice = false, text = "  ", atMs = 3_000L)
        val entries = store.entries()
        assertEquals(2, entries.size)
        assertEquals("打开设置", entries[0].text)
        assertEquals(false, entries[0].voice)
        assertEquals("scroll down", entries[1].text)
        assertEquals(true, entries[1].voice)

        val reopened = SessionLogStore(file)
        assertEquals(2, reopened.entries().size)

        assertEquals(2, reopened.clear())
        assertTrue(reopened.entries().isEmpty())
        assertTrue(SessionLogStore(file).entries().isEmpty())
    }

    @Test
    fun theOldestEntriesAreDroppedPastTheCap() {
        val dir = Files.createTempDirectory("session-log-cap").toFile()
        val file = File(dir, SessionLogStore.FILE_NAME)
        val store = SessionLogStore(file)
        val total = SessionLogStore.MAX_ENTRIES + 5
        for (i in 0 until total) store.record(false, "line $i", i.toLong())
        val entries = store.entries()
        assertEquals(SessionLogStore.MAX_ENTRIES, entries.size)
        assertEquals("line 5", entries.first().text)
    }
}
