package com.workdive.overlay.service

import android.accessibilityservice.AccessibilityService
import android.content.Context
import android.graphics.Bitmap
import com.workdive.overlay.OverlayLog
import com.workdive.overlay.capture.Geometry
import com.workdive.overlay.input.WorkDiveAccessibilityService

/**
 * Screen frames for the agent loop. Grabs the display through the bound accessibility
 * service's takeScreenshot(), so there is no system screen-sharing consent dialog and no
 * persistent "screen is being recorded" chip. Frames are scaled to the model's budget size.
 */
class ScreenCapture(private val context: Context) {
    private var last: Bitmap? = null

    fun start(): Boolean =
        WorkDiveAccessibilityService.instance != null || WorkDiveAccessibilityService.ready(context)

    /** Grab the newest frame. Runs on a background thread; returns the previous frame if a grab fails. */
    fun capture(): Bitmap? {
        val svc = WorkDiveAccessibilityService.instance ?: return last
        var full = svc.screenshot()
        if (full == null) {
            // takeScreenshot is rate-limited by the system; a short pause usually clears it.
            runCatching { Thread.sleep(350) }
            full = svc.screenshot() ?: return last
        }
        val geo = Geometry.current(context)
        val frame = if (full.width == geo.videoW && full.height == geo.videoH) {
            full
        } else {
            val scaled = Bitmap.createScaledBitmap(full, geo.videoW, geo.videoH, true)
            if (scaled !== full) full.recycle()
            scaled
        }
        last = frame
        return frame
    }

    fun stop() {
        last = null
    }

    companion object {
        /** Save one screenshot to the app's captures folder; returns the file or null. */
        fun saveSnapshot(context: Context): String? {
            val svc = WorkDiveAccessibilityService.instance ?: return null
            val bmp = svc.screenshot() ?: return null
            return try {
                val dir = java.io.File(context.getExternalFilesDir("captures"), "").apply { mkdirs() }
                val file = java.io.File(dir, "workdive_${System.currentTimeMillis()}.jpg")
                java.io.FileOutputStream(file).use { out ->
                    bmp.compress(Bitmap.CompressFormat.JPEG, 88, out)
                }
                OverlayLog.i("Saved snapshot -> ${file.name}")
                file.name
            } catch (t: Throwable) {
                OverlayLog.w("Snapshot save failed: ${t.javaClass.simpleName}")
                null
            } finally {
                bmp.recycle()
            }
        }
    }
}
