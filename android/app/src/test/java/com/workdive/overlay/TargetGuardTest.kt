package com.workdive.overlay

import com.workdive.overlay.agent.TargetGuard
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The pre-tap drift gate: same picture passes, a changed target is refused. */
class TargetGuardTest {
    private fun frame(w: Int, h: Int, argb: Int = 0xFF202020.toInt()) = IntArray(w * h) { argb }

    @Test
    fun identicalWindowsHaveNotDrifted() {
        val w = 100
        val h = 100
        val a = frame(w, h)
        val b = frame(w, h)
        val wa = TargetGuard.crop(a, w, h, 50, 50)!!
        val wb = TargetGuard.crop(b, w, h, 50, 50)!!
        assertFalse(TargetGuard.drifted(wa, wb))
    }

    @Test
    fun aChangedTargetWindowIsDrifted() {
        val w = 100
        val h = 100
        val before = frame(w, h)
        val after = frame(w, h)
        // A bright block suddenly covering the target area (dialog/spinner replacing a button).
        for (y in 40..60) for (x in 40..60) after[y * w + x] = 0xFFF0F0F0.toInt()
        val wa = TargetGuard.crop(before, w, h, 50, 50)!!
        val wb = TargetGuard.crop(after, w, h, 50, 50)!!
        assertTrue(TargetGuard.drifted(wa, wb))
    }

    @Test
    fun jpegNoiseBelowThresholdDoesNotCountAsDrift() {
        val w = 64
        val before = frame(w, w, 0xFF404040.toInt())
        val after = IntArray(w * w) { i ->
            val base = (before[i] and 0xFF) + (if (i % 2 == 0) 5 else -5)
            0xFF000000.toInt() or (base shl 16) or (base shl 8) or base
        }
        val wa = TargetGuard.crop(before, w, w, 32, 32)!!
        val wb = TargetGuard.crop(after, w, w, 32, 32)!!
        assertFalse(TargetGuard.drifted(wa, wb))
    }

    @Test
    fun anEdgeTargetIsClampedNotRejected() {
        val frame = frame(40, 40)
        val window = TargetGuard.crop(frame, 40, 40, 0, 0)
        assertTrue(window != null && window.size == TargetGuard.WINDOW * TargetGuard.WINDOW)
        assertNull(TargetGuard.crop(frame, 40, 40, -1, 0))
        assertNull(TargetGuard.crop(frame, 40, 40, 40, 0))
    }
}
