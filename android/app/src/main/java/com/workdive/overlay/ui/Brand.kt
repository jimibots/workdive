package com.workdive.overlay.ui

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.*
import android.view.View
import kotlin.math.*
import kotlin.random.Random

/**
 * WorkDive brand mark: the shared three-bar voice glyph — two short ink bars
 * flanking a tall orange centre bar — on the graphite rounded tile used by the
 * macOS app icon and the Android launcher icon.
 *
 * Non-intro (home) draws the tile filling the view; [intro] plays the first-run
 * reveal: the tile fades in, the bars rise into place and a burst of dust
 * settles around them.
 */
class Brand @JvmOverloads constructor(context: Context, private val intro: Boolean = false) : View(context) {
    private val tile = Paint(Paint.ANTI_ALIAS_FLAG)
    private val rim = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE }
    private val bars = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
    }
    private val dust = Paint(Paint.ANTI_ALIAS_FLAG)
    private val clip = Path()
    private var shaderSide = 0f
    private var progress = 1f
    private var animation: ValueAnimator? = null
    private var started = false
    private val particles = if (intro) makeParticles() else emptyArray()

    private class Dot(val x: Float, val y: Float, val dx: Float, val dy: Float,
                      val lag: Float, val radius: Float, val color: Int)

    private fun makeParticles(): Array<Dot> {
        val random = Random(19)
        val colors = intArrayOf(0xffff9500.toInt(), 0xfff4f1ea.toInt(),
            0xffc9c5bb.toInt(), 0xff8b8880.toInt())
        return Array(480) {
            val angle = random.nextFloat() * 2f * PI.toFloat()
            val r0 = 0.05f + random.nextFloat() * 0.16f
            val x = cos(angle) * r0
            val y = sin(angle) * r0 * 1.5f
            val speed = 0.2f + random.nextFloat() * 0.45f
            Dot(x, y, cos(angle) * speed * 1.4f, sin(angle) * speed,
                random.nextFloat() * 0.44f, 0.0028f + random.nextFloat() * 0.0068f, colors.random(random))
        }
    }

    override fun onVisibilityAggregated(isVisible: Boolean) {
        super.onVisibilityAggregated(isVisible)
        if (!isVisible) {
            finishIntro()
        } else if (intro && !started && ValueAnimator.areAnimatorsEnabled()) {
            started = true
            progress = 0f
            animation = ValueAnimator.ofFloat(0f, 1f).apply {
                duration = 1650
                interpolator = android.view.animation.LinearInterpolator()
                addUpdateListener {
                    progress = it.animatedValue as Float
                    invalidate()
                }
                start()
            }
        }
    }

    fun finishIntro() {
        animation?.cancel()
        animation = null
        progress = 1f
        invalidate()
    }

    override fun onDetachedFromWindow() {
        finishIntro()
        super.onDetachedFromWindow()
    }

    override fun onDraw(canvas: Canvas) {
        val cx = width / 2f
        val cy = height / 2f
        val avail = min(width - paddingLeft - paddingRight, height - paddingTop - paddingBottom).toFloat()
        val side = avail * (if (intro) INTRO_SIDE else 1f)
        val half = side / 2f
        val radius = half * 0.3632f   // 186/1024 of the tile side, matching AppIcon.icns

        canvas.save()
        canvas.translate(cx, cy)

        val tileAlpha = if (intro) ((progress - 0.04f) / 0.38f).coerceIn(0f, 1f) else 1f
        val grow = if (intro) ((progress - 0.42f) / 0.46f).coerceIn(0f, 1f) else 1f
        val eased = 1f - (1f - grow) * (1f - grow) * (1f - grow)

        if (tileAlpha > 0f) {
            if (shaderSide != side) {
                shaderSide = side
                tile.shader = LinearGradient(0f, -half, 0f, half,
                    intArrayOf(0xff22242a.toInt(), 0xff0e0f11.toInt()), null, Shader.TileMode.CLAMP)
            }
            tile.alpha = (tileAlpha * 255).toInt()
            canvas.drawRoundRect(-half, -half, half, half, radius, radius, tile)
            rim.color = Color.argb((tileAlpha * 26).toInt(), 255, 255, 255)
            rim.strokeWidth = max(1.2f, side * 0.0032f)
            canvas.drawRoundRect(-half, -half, half, half, radius, radius, rim)
        }

        if (intro && progress < 1f) {
            clip.reset()
            clip.addRoundRect(-half, -half, half, half, radius, radius, Path.Direction.CW)
            canvas.save()
            canvas.clipPath(clip)
            for (p in particles) {
                val t = ((progress - p.lag) / 0.52f).coerceIn(0f, 1f)
                val drift = 0.55f + t * 0.45f
                dust.color = p.color
                dust.alpha = ((1f - t) * 0.8f * 255).toInt().coerceIn(0, 255)
                canvas.drawCircle((p.x + p.dx * drift) * side, (p.y + p.dy * drift) * side,
                    p.radius * side, dust)
            }
            canvas.restore()
        }

        if (eased > 0f) {
            val unit = side * UNIT
            val lift = -(1f - eased) * side * 0.09f
            // Soft contact shadow under the bars, then the bars themselves.
            drawBars(canvas, unit, min(1f, grow * 1.15f), lift + side * 0.014f, true)
            drawBars(canvas, unit, min(1f, grow * 1.15f), lift, false)
        }

        canvas.restore()
    }

    /** Three round-capped bars on the shared 24-unit grid; [grow] scales their length. */
    private fun drawBars(canvas: Canvas, unit: Float, grow: Float, yOff: Float, shadow: Boolean) {
        val inkColor = if (shadow) Color.argb(44, 0, 0, 0) else 0xfff4f1ea.toInt()
        val centreColor = if (shadow) inkColor else VOICE_ORANGE
        val g = max(0.08f, grow)
        bars.color = inkColor
        bars.strokeWidth = 2.4f * unit
        for (dx in floatArrayOf(-5f, 5f)) {
            val h = 4f * unit * g
            canvas.drawLine(dx * unit, yOff - h, dx * unit, yOff + h, bars)
        }
        bars.color = centreColor
        bars.strokeWidth = 3.2f * unit
        val h = 7f * unit * g
        canvas.drawLine(0f, yOff - h, 0f, yOff + h, bars)
    }

    private companion object {
        /** Glyph unit as a fraction of the tile side (matches make-app-icon.py). */
        const val UNIT = 0.029f
        /** Tile side as a fraction of the shorter view dimension in the intro layout. */
        const val INTRO_SIDE = 0.78f
    }
}
