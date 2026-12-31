package com.workdive.overlay.model

import org.json.JSONObject
import java.io.File

/** One typed or spoken command in the session log. */
data class SessionEntry(
    val atMs: Long,
    val voice: Boolean,
    val text: String,
)

/**
 * Session log on disk: one JSON line per command the operator typed or spoke,
 * newest last, capped at [MAX_ENTRIES]. The Android counterpart of the desktop
 * `session-log.jsonl`.
 */
class SessionLogStore(private val file: File?) {
    /** Append one command. Blank text is ignored. */
    @Synchronized
    fun record(voice: Boolean, text: String, atMs: Long) {
        if (text.isBlank()) return
        val f = file ?: return
        runCatching {
            f.parentFile?.mkdirs()
            f.appendText(
                JSONObject()
                    .put("at", atMs)
                    .put("source", if (voice) "voice" else "text")
                    .put("text", text)
                    .toString() + "\n",
            )
        }
    }

    /** Every entry, oldest first; the oldest past [MAX_ENTRIES] are skipped. */
    @Synchronized
    fun entries(): List<SessionEntry> {
        val f = file ?: return emptyList()
        if (!f.isFile) return emptyList()
        val out = ArrayList<SessionEntry>()
        runCatching {
            f.readLines().forEach { line ->
                if (line.isBlank()) return@forEach
                val o = runCatching { JSONObject(line) }.getOrNull() ?: return@forEach
                val text = o.optString("text", "")
                if (text.isNotBlank()) {
                    out.add(
                        SessionEntry(
                            atMs = o.optLong("at", 0L),
                            voice = o.optString("source", "text") == "voice",
                            text = text,
                        ),
                    )
                }
            }
        }
        return if (out.size > MAX_ENTRIES) out.takeLast(MAX_ENTRIES) else out
    }

    /** Drop every entry in memory and on disk. Returns how many were removed. */
    @Synchronized
    fun clear(): Int {
        val count = entries().size
        file?.let { runCatching { if (it.exists()) it.writeText("") } }
        return count
    }

    companion object {
        const val FILE_NAME = "session-log.jsonl"
        const val MAX_ENTRIES = 500
    }
}
