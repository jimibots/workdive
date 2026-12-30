package com.workdive.overlay.agent

import android.graphics.Bitmap

/**
 * Pure time-bounded ring used by [FrameHistory]: keeps the most recent [maxFrames]
 * entries newer than [windowMs] and finds the entry closest to "N seconds ago".
 * Kept generic so the selection rules are testable on the JVM without Bitmap.
 */
class RecentRing<T : Any>(
    private val windowMs: Long = 60_000L,
    private val maxFrames: Int = 64,
    private val clock: () -> Long = { System.currentTimeMillis() },
) {
    data class Entry<T>(val atMs: Long, val value: T)

    private val entries = ArrayDeque<Entry<T>>()

    /** Store [value] at now; drops entries older than the window and beyond the cap. */
    @Synchronized
    fun remember(value: T, onEvict: (T) -> Unit = {}): Boolean {
        val now = clock()
        while (entries.isNotEmpty() && now - entries.first().atMs > windowMs) {
            onEvict(entries.removeFirst().value)
        }
        while (entries.size >= maxFrames) {
            onEvict(entries.removeFirst().value)
        }
        entries.addLast(Entry(now, value))
        return true
    }

    /** Drop entries older than the window (also called before reads so size stays honest). */
    private fun prune(now: Long, onEvict: (T) -> Unit = {}) {
        while (entries.isNotEmpty() && now - entries.first().atMs > windowMs) {
            onEvict(entries.removeFirst().value)
        }
    }

    /**
     * The stored entry captured closest to [secondsAgo] seconds before now, or null
     * when the ring is empty or nothing that old exists yet.
     */
    @Synchronized
    fun about(secondsAgo: Int): T? {
        val now = clock()
        prune(now)
        val target = now - secondsAgo.coerceIn(0, 60) * 1_000L
        if (entries.isEmpty()) return null
        // Nothing that old exists yet (the oldest entry is still newer than the target).
        if (secondsAgo > 0 && entries.first().atMs > target) return null
        return entries.minByOrNull { kotlin.math.abs(it.atMs - target) }?.value
    }

    @Synchronized
    fun clear(onEvict: (T) -> Unit = {}) {
        while (entries.isNotEmpty()) onEvict(entries.removeFirst().value)
    }

    @Synchronized
    fun size(): Int {
        prune(clock())
        return entries.size
    }
}

/**
 * Bounded in-memory history of recent frames for `look_back`, mirroring the desktop
 * 60 second / 64 frame ring. Frames are downscaled ARGB copies so memory stays small
 * even on a phone; the ring drops anything older than the window or beyond [MAX_FRAMES].
 */
class FrameHistory(
    windowMs: Long = 60_000L,
    maxFrames: Int = 64,
    private val maxEdge: Int = 512,
    clock: () -> Long = { System.currentTimeMillis() },
) {
    private val ring = RecentRing<Bitmap>(windowMs, maxFrames, clock)

    /** Store a downscaled copy of [frame]; the caller keeps ownership of the original. */
    fun remember(frame: Bitmap?) {
        if (frame == null || frame.isRecycled || frame.width <= 0 || frame.height <= 0) return
        val copy = downscale(frame, maxEdge) ?: return
        ring.remember(copy) { it.recycle() }
    }

    /** The stored frame captured closest to [secondsAgo] seconds before now, or null. */
    fun about(secondsAgo: Int): Bitmap? = ring.about(secondsAgo)

    fun clear() = ring.clear { it.recycle() }

    fun size(): Int = ring.size()

    private fun downscale(src: Bitmap, edge: Int): Bitmap? = runCatching {
        val long = maxOf(src.width, src.height)
        if (long <= edge) return src.copy(Bitmap.Config.ARGB_8888, false)
        val scale = edge.toFloat() / long
        val w = (src.width * scale).toInt().coerceAtLeast(1)
        val h = (src.height * scale).toInt().coerceAtLeast(1)
        Bitmap.createScaledBitmap(src, w, h, true)
    }.getOrNull()
}
