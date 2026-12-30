package com.workdive.overlay

import com.workdive.overlay.voice.VoiceInput
import com.workdive.overlay.voice.VoiceInput.Stop
import com.workdive.overlay.voice.VoiceInput.interimDue
import com.workdive.overlay.voice.VoiceInput.stopReason
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The endpointer decides when to stop recording; a wrong verdict either cuts the user off or hangs. */
class VoiceEndpointTest {
    @Test
    fun keepsListeningWhileTheUserIsStillStarting() {
        assertEquals(Stop.NONE, stopReason(heardSpeech = false, silentMs = 500, elapsedMs = 1_000))
    }

    @Test
    fun givesUpWhenNobodySpeaks() {
        assertEquals(
            Stop.START_TIMEOUT,
            stopReason(heardSpeech = false, silentMs = 6_500, elapsedMs = 6_500),
        )
    }

    @Test
    fun endsAfterTrailingSilence() {
        assertEquals(
            Stop.END_SILENCE,
            stopReason(heardSpeech = true, silentMs = VoiceInput.END_SILENCE_MS + 40, elapsedMs = 3_000),
        )
    }

    @Test
    fun keepsListeningWhileTheUserTalks() {
        assertEquals(Stop.NONE, stopReason(heardSpeech = true, silentMs = 0, elapsedMs = 4_000))
    }

    @Test
    fun hardStopsALongUtterance() {
        assertEquals(Stop.MAX_LENGTH, stopReason(heardSpeech = true, silentMs = 0, elapsedMs = 15_100))
    }

    @Test
    fun noInterimCaptionWhileTheRoomIsSilent() {
        assertFalse(interimDue(heardSpeech = false, elapsedMs = 2_000, lastDecodeMs = -1, busy = false))
    }

    @Test
    fun firstInterimCaptionArrivesEarlyInTheUtterance() {
        assertFalse(interimDue(heardSpeech = true, elapsedMs = 300, lastDecodeMs = -1, busy = false))
        assertTrue(
            interimDue(
                heardSpeech = true,
                elapsedMs = VoiceInput.PARTIAL_FIRST_MS,
                lastDecodeMs = -1,
                busy = false,
            ),
        )
    }

    @Test
    fun laterCaptionsArePacedByTheInterval() {
        assertFalse(interimDue(heardSpeech = true, elapsedMs = 800, lastDecodeMs = 400, busy = false))
        assertTrue(
            interimDue(
                heardSpeech = true,
                elapsedMs = 400 + VoiceInput.PARTIAL_INTERVAL_MS,
                lastDecodeMs = 400,
                busy = false,
            ),
        )
    }

    @Test
    fun aRunningDecodeSkipsTheTickInsteadOfQueueing() {
        assertFalse(interimDue(heardSpeech = true, elapsedMs = 4_000, lastDecodeMs = 400, busy = true))
    }
}
