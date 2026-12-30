package com.workdive.overlay

import com.workdive.overlay.agent.FrameHistory
import com.workdive.overlay.agent.RecentRing
import com.workdive.overlay.agent.TakeoverPolicy
import com.workdive.overlay.agent.WaitGate
import com.workdive.overlay.model.CostLedger
import com.workdive.overlay.model.Pricing
import com.workdive.overlay.model.TokenUsage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** Desktop-parity rules for the cost ledger, semantic waits, look_back history and takeover pause. */
class AndroidPortTest {
    // ---- Pricing: time-aware DeepSeek peak + dearest-tariff estimate for unknown models ----

    private fun usage(input: Long = 1_000, output: Long = 100) = TokenUsage(input, 0, output)

    @Test
    fun deepseekChargesDoubleDuringWeekdayPeakWindowsOnly() {
        // 2026-12-24 00:00 UTC is a Thursday.
        val midnight = 1_798_070_400_000L
        val base = Pricing.quoteMicroUsdAt("deepseek-chat", usage(), midnight)
        val peak = Pricing.quoteMicroUsdAt("deepseek-chat", usage(), midnight + 2 * 3_600_000)
        assertEquals(420L, base)
        assertEquals(840L, peak)
        // 05:00 UTC is between the two peak windows.
        assertEquals(420L, Pricing.quoteMicroUsdAt("deepseek-chat", usage(), midnight + 5 * 3_600_000))
        // Saturday 02:00 UTC is a weekend: no peak.
        assertEquals(
            420L,
            Pricing.quoteMicroUsdAt("deepseek-chat", usage(), midnight + 2 * 86_400_000 + 2 * 3_600_000),
        )
        // Other providers never double.
        assertEquals(3_500L, Pricing.quoteMicroUsdAt("gpt-4o", usage(), midnight + 2 * 3_600_000))
    }

    @Test
    fun peakWindowBoundariesAreExact() {
        val midnight = 1_798_070_400_000L
        assertFalse(Pricing.deepSeekPeak(midnight)) // 00:59 is off-peak
        assertTrue(Pricing.deepSeekPeak(midnight + 3_600_000)) // 01:00
        assertTrue(Pricing.deepSeekPeak(midnight + 3 * 3_600_000 + 3_599_000)) // 03:59:59
        assertFalse(Pricing.deepSeekPeak(midnight + 4 * 3_600_000)) // 04:00
        assertTrue(Pricing.deepSeekPeak(midnight + 6 * 3_600_000)) // 06:00
        assertFalse(Pricing.deepSeekPeak(midnight + 10 * 3_600_000)) // 10:00
    }

    @Test
    fun unknownModelIsEstimatedAtTheDearestPublishedTariff() {
        val known = Pricing.quoteMicroUsd("gpt-4o", usage())!!
        val worst = Pricing.worstCaseMicroUsd(usage())
        assertTrue("worst $worst must not be below gpt-4o $known", worst >= known)
        // An unknown model is never free: quoteOrWorstCase charges the worst case and flags it.
        val (cost, knownFlag) = Pricing.quoteOrWorstCase("some-new-model", usage(), 0L)
        assertFalse(knownFlag)
        assertEquals(worst, cost)
        // A catalog model keeps its own tariff and is flagged known.
        val (c, k) = Pricing.quoteOrWorstCase("deepseek-chat", usage(), 0L)
        assertTrue(k)
        assertEquals(420L, c)
    }

    // ---- CostLedger: persistence, cross-session daily/total caps, unknown counted ----

    @Test
    fun ledgerPersistsAndCapsHoldAcrossRestart() {
        val f = File.createTempFile("wd-costs", ".jsonl").apply { delete() }
        try {
            val day = 1_798_070_400_000L // Thu 00:00 UTC
            val first = CostLedger(f)
            val charged = first.record("deepseek-chat", usage(1_000, 100), day + 3_600_000) // 01:00 peak? no: 00:00 + 1h = 01:00 -> peak
            assertEquals(840L, charged)
            val unknown = first.record("mystery-model", usage(1_000, 100), day + 2 * 86_400_000)
            assertTrue(unknown >= 3_500L)

            // A fresh instance (app restart) sees the same spend.
            val second = CostLedger(f)
            // The deepseek call happened on the first day; the unknown model two days later.
            val firstDay = second.summary(day + 3_600_000)
            assertEquals(840L, firstDay.todayMicroUsd)
            assertEquals(840L + unknown, firstDay.totalMicroUsd)
            val laterDay = second.summary(day + 2 * 86_400_000)
            assertEquals(unknown, laterDay.todayMicroUsd)
            assertEquals(2, laterDay.calls)
            assertEquals(1, laterDay.unknownCalls)
            assertEquals(840L + unknown, laterDay.totalMicroUsd)

            // Daily cap blocks only a day whose own spend reached it; an unused next day is open.
            assertNotNull(second.blockReason(day + 3_600_000, dailyLimitMicro = 100L, totalLimitMicro = null))
            assertNotNull(second.blockReason(day + 2 * 86_400_000, dailyLimitMicro = 100L, totalLimitMicro = null))
            assertNull(second.blockReason(day + 3 * 86_400_000, dailyLimitMicro = 100L, totalLimitMicro = null))
            // Total cap counts every day, including spend from days ago.
            assertNotNull(second.blockReason(day + 3 * 86_400_000, dailyLimitMicro = null, totalLimitMicro = 1_000L))

            second.clear()
            assertEquals(0, CostLedger(f).summary(day).calls)
        } finally {
            f.delete()
        }
    }

    // ---- wait for screen: two unchanged frames in a row ----

    @Test
    fun waitOnScreenEndsAfterTwoUnchangedFramesAndResetsOnChange() {
        var identical = true
        val stable = WaitGate.ScreenStable { a, b -> identical && a.contentEquals(b) }
        // First frame never ends the wait; a changed frame resets the count.
        assertFalse(stable.accept(intArrayOf(1)))
        assertFalse(stable.accept(intArrayOf(2)))
        assertFalse(stable.accept(intArrayOf(2)))
        assertTrue(stable.accept(intArrayOf(2)))
        // Identical pair counting itself is 2 stable comparisons after the change.
        val again = WaitGate.ScreenStable { a, b -> identical && a.contentEquals(b) }
        assertFalse(again.accept(intArrayOf(7)))
        assertFalse(again.accept(intArrayOf(7)))
        assertTrue(again.accept(intArrayOf(7)))
    }

    @Test
    fun waitCapIsClampedAndSleepIsBoundedByTheRemainingBudget() {
        assertEquals(8_000L, WaitGate.clampMaxMs(null))
        assertEquals(3_600_000L, WaitGate.clampMaxMs(9_999_999L))
        assertEquals(0L, WaitGate.clampMaxMs(-5L))
        assertEquals(WaitGate.POLL_MS, WaitGate.nextSleep(0, 8_000))
        assertEquals(80L, WaitGate.nextSleep(7_920, 8_000))
        assertEquals(0L, WaitGate.nextSleep(8_000, 8_000))
        assertTrue(WaitGate.woke(3, 4))
        assertFalse(WaitGate.woke(4, 4))
    }

    // ---- look_back: 60 s / 64 frame ring, closest frame, nothing too old ----

    @Test
    fun recentRingKeepsTheClosestFrameWithinTheWindow() {
        var now = 1_000_000L
        val ring = RecentRing<String>(windowMs = 60_000, maxFrames = 3, clock = { now })
        ring.remember("a")
        now += 10_000
        ring.remember("b")
        now += 10_000
        ring.remember("c")
        now += 10_000
        ring.remember("d") // evicts "a" (cap 3)
        assertEquals(3, ring.size())
        // At t=1_030_000: b is 20 s old, c 10 s old, d 0 s old.
        assertEquals("d", ring.about(0))
        assertEquals("c", ring.about(10))
        assertEquals("b", ring.about(20))
        // Asking for 30 s ago: nothing that old survived the cap, so look_back must fail.
        assertNull(ring.about(30))
        // After 45 s more (t=1_075_000): b (65 s old) fell out of the window, c (55 s) and d (45 s) remain.
        now += 45_000
        assertEquals("d", ring.about(45))
        assertEquals("c", ring.about(55))
        assertEquals(2, ring.size())
    }

    @Test
    fun frameHistoryDoesNotThrowWithoutFrames() {
        val h = FrameHistory(windowMs = 60_000)
        assertNull(h.about(5))
        h.remember(null)
        assertEquals(0, h.size())
        h.clear()
    }

    // ---- takeover pause rule ----

    @Test
    fun takeoverPausesTheOperatorButNotTheAgentsOwnTouch() {
        val a = TakeoverPolicy.Action.TOUCH
        assertEquals("触摸屏幕", TakeoverPolicy.pauseReason(a, agentInput = false, turnRunning = true, takeoverEnabled = true))
        // The agent's own dispatched tap is never treated as the operator.
        assertNull(TakeoverPolicy.pauseReason(a, agentInput = true, turnRunning = true, takeoverEnabled = true))
        // Nothing to pause when no turn is running.
        assertNull(TakeoverPolicy.pauseReason(a, agentInput = false, turnRunning = false, takeoverEnabled = true))
        // Tokens/keys respect the takeover switch; screen-off always pauses.
        assertNull(TakeoverPolicy.pauseReason(TakeoverPolicy.Action.KEY, false, true, takeoverEnabled = false))
        assertEquals("按键", TakeoverPolicy.pauseReason(TakeoverPolicy.Action.KEY, false, true, takeoverEnabled = true))
        assertEquals("屏幕已关闭", TakeoverPolicy.pauseReason(TakeoverPolicy.Action.SCREEN_OFF, false, true, takeoverEnabled = false))
    }

    // ---- startTransition / visibility ----

    @Test
    fun accountDateFormatIsStable() {
        // Sanity: micro-USD formatting stays readable for the settings page.
        assertEquals("\$0.00042", Pricing.formatUsd(420))
        assertEquals("\$1.2346", Pricing.formatUsd(1_234_567))
    }
}
