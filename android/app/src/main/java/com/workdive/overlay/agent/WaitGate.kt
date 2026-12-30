package com.workdive.overlay.agent

import org.json.JSONObject

/**
 * Pure logic behind `wait {for: screen|step|user}` and the streamed-argument warm-up.
 *
 * Keeps the decision rules testable on the JVM without Bitmap or coroutines:
 * - [ScreenStable] counts consecutive unchanged frame pairs (the desktop rule is two
 *   unchanged comparisons in a row, polling a few times a second up to `max_ms`).
 * - [WaitGate.woke] decides whether a `step`/`user` wait ended because the operator
 *   acted after the wait started.
 * - [WarmSlot] is the single-slot warm-up cache: a streamed tool call whose arguments
 *   are complete fills an empty slot; the accepted batch consumes it. A preview never
 *   executes anything and never emits an event.
 */
object WaitGate {
    const val POLL_MS = 150L
    const val DEFAULT_MAX_MS = 8_000L
    const val MAX_MAX_MS = 3_600_000L
    const val REQUIRED_STABLE = 2

    /** Waits for [REQUIRED_STABLE] consecutive unchanged frames or the cap. */
    class ScreenStable(
        private val same: (previous: IntArray, next: IntArray) -> Boolean,
    ) {
        private var previous: IntArray? = null
        private var stable = 0

        /**
         * Feed the next frame; true when the screen has settled (the wait should end).
         * The first frame never ends the wait; a changed frame resets the count.
         */
        fun accept(frame: IntArray?): Boolean {
            if (frame == null) return false
            val before = previous
            val unchanged = before != null && same(before, frame)
            stable = if (unchanged) stable + 1 else 0
            previous = frame
            return stable >= REQUIRED_STABLE
        }
    }

    /** True when the operator acted after the wait began (monotonic counter moved). */
    fun woke(startedSeq: Long, currentSeq: Long): Boolean = currentSeq > startedSeq

    /**
     * How long the next poll may sleep: bounded by the remaining budget and the poll
     * interval. Returns 0 when the deadline has already passed.
     */
    fun nextSleep(elapsedMs: Long, maxMs: Long): Long {
        val remaining = maxMs - elapsedMs
        if (remaining <= 0) return 0
        return minOf(POLL_MS, remaining)
    }

    /** Clamp a requested wait cap to the supported range (default 8 s, cap 1 hour). */
    fun clampMaxMs(raw: Long?): Long =
        (raw ?: DEFAULT_MAX_MS).coerceIn(0L, MAX_MAX_MS)

    /**
     * A streamed tool call whose arguments just became a complete JSON object, as an
     * advisory warm-up key. Only tools that act on the screen are useful; a bare
     * coordinate pair still tells the guard which area the next frame is for.
     * Anything incomplete yields null.
     */
    fun previewKey(name: String, arguments: String): String? {
        if (name !in setOf("tap", "long_press", "swipe", "scroll", "input_text", "open_app")) return null
        val o = runCatching { JSONObject(arguments) }.getOrNull() ?: return null
        return when (name) {
            "tap", "long_press" -> {
                val x = o.optDouble("x", Double.NaN)
                val y = o.optDouble("y", Double.NaN)
                if (x.isNaN() || y.isNaN()) null else "$name@${x.toInt()},${y.toInt()}"
            }
            "open_app" -> o.optString("app").ifEmpty { o.optString("name") }.ifEmpty { o.optString("package") }
                .takeIf { it.isNotBlank() }?.let { "open_app:$it" }
            else -> "$name:ok"
        }
    }

    /** Single-slot warm-up cache shared by the stream preview and the next-frame guard. */
    class WarmSlot<T : Any> {
        private var value: T? = null
        private var savedAtMs: Long = 0L

        @Synchronized
        fun offer(item: T, atMs: Long): Boolean {
            if (value != null) return false
            value = item
            savedAtMs = atMs
            return true
        }

        /** Consume the warm item when it is still fresh (within [maxAgeMs]). */
        @Synchronized
        fun take(maxAgeMs: Long, nowMs: Long): T? {
            val v = value ?: return null
            value = null
            return if (nowMs - savedAtMs <= maxAgeMs) v else null
        }

        @Synchronized
        fun clear() {
            value = null
            savedAtMs = 0L
        }

        @Synchronized
        fun has(): Boolean = value != null
    }
}
