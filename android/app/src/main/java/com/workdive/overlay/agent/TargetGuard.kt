package com.workdive.overlay.agent

/**
 * Refuses a tap when the area under the target no longer looks like the frame the model saw.
 *
 * Same idea as the desktop pre-click drift gate: the model decides on a screenshot, and a
 * moving list, a loading spinner replacing a button or a dialog covering it all change what
 * sits under the tap coordinates. Comparing a small window around the target before touching
 * the screen turns "tapped the wrong thing" into "target changed, look again".
 *
 * Pure integer maths over ARGB windows so it runs in JVM unit tests without Android Bitmap.
 */
object TargetGuard {
    /** Half-size of the window around the tap, in screenshot pixels. */
    const val RADIUS = 32

    /** Side of the square window compared around a target. */
    const val WINDOW = RADIUS * 2 + 1

    /** Per-channel difference above which a pixel counts as changed (ignores JPEG noise). */
    private const val CHANNEL_DRIFT = 24

    /** Share of changed pixels above which the area counts as drifted. */
    private const val DRIFT_SHARE = 0.10

    /**
     * True when two same-sized ARGB windows (row-major, [width] = [WINDOW]) differ
     * meaningfully. An empty pair or mismatched lengths never counts as drifted.
     */
    fun drifted(before: IntArray, after: IntArray, width: Int = WINDOW): Boolean {
        if (before.isEmpty() || before.size != after.size || width <= 0) return false
        var changed = 0
        for (i in before.indices) {
            val p = before[i]
            val q = after[i]
            val diff = maxOf(
                kotlin.math.abs(((p shr 16) and 0xFF) - ((q shr 16) and 0xFF)),
                kotlin.math.abs(((p shr 8) and 0xFF) - ((q shr 8) and 0xFF)),
                kotlin.math.abs((p and 0xFF) - (q and 0xFF)),
            )
            if (diff > CHANNEL_DRIFT) changed++
        }
        return changed.toDouble() / before.size.toDouble() > DRIFT_SHARE
    }

    /**
     * Copies a square window centred on ([cx], [cy]) out of a full ARGB frame.
     * Out-of-frame parts are filled with the nearest edge pixel so the window always
     * has [side] * [side] entries; returns null when the frame or centre is invalid.
     */
    fun crop(
        frame: IntArray,
        frameW: Int,
        frameH: Int,
        cx: Int,
        cy: Int,
        side: Int = WINDOW,
    ): IntArray? {
        if (frameW <= 0 || frameH <= 0 || frame.size < frameW * frameH || side <= 0) return null
        if (cx !in 0 until frameW || cy !in 0 until frameH) return null
        val half = side / 2
        val out = IntArray(side * side)
        for (dy in 0 until side) {
            val y = (cy - half + dy).coerceIn(0, frameH - 1)
            val row = y * frameW
            for (dx in 0 until side) {
                val x = (cx - half + dx).coerceIn(0, frameW - 1)
                out[dy * side + dx] = frame[row + x]
            }
        }
        return out
    }
}
