package com.workdive.overlay

import android.util.Log
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.CopyOnWriteArrayList

object OverlayLog {
    private const val TAG = "WorkDiveOverlay"
    private const val MAX_LINES = 120
    private const val FILE_MAX = 512 * 1024
    private val fmt = SimpleDateFormat("HH:mm:ss.SSS", Locale.US)
    private val stamp = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US)
    private val lines = ArrayDeque<String>()
    private val listeners = CopyOnWriteArrayList<(String) -> Unit>()

    @Volatile
    var lastRedactedSecret: String? = null

    /** Optional per-app log file (set once from Application/Service); written off the caller thread. */
    @Volatile
    private var logFile: java.io.File? = null
    private val writer = java.util.concurrent.Executors.newSingleThreadExecutor { r ->
        Thread(r, "sky-log").apply { isDaemon = true }
    }

    fun attachFile(file: java.io.File) {
        logFile = file
    }

    /** Mirror this session's log into the app's private files/logs/session.log. */
    fun attachSession(context: android.content.Context) {
        runCatching {
            val dir = java.io.File(context.filesDir, "logs").apply { mkdirs() }
            attachFile(java.io.File(dir, "session.log"))
        }
    }

    /** Last [count] lines of the durable session log, oldest first. */
    fun fileTail(count: Int = 60): List<String> = runCatching {
        val f = logFile ?: return emptyList()
        if (!f.isFile) return emptyList()
        f.readLines().takeLast(count)
    }.getOrDefault(emptyList())

    fun filePath(): String? = logFile?.absolutePath

    fun sanitize(msg: String): String {
        var out = msg
        lastRedactedSecret?.takeIf { it.length >= 16 }?.let { secret ->
            if (out.contains(secret)) out = out.replace(secret, "[REDACTED]")
        }
        out = out.replace(Regex("Bearer\\s+[A-Za-z0-9._~+/=-]+"), "Bearer [REDACTED]")
        out = out.replace(Regex("eyJ[A-Za-z0-9_-]{20,}\\.[A-Za-z0-9_-]{20,}\\.[A-Za-z0-9_-]+"), "[REDACTED_JWT]")
        return out
    }

    fun i(msg: String) {
        val safe = emit("I", msg)
        runCatching { Log.i(TAG, safe) }
    }

    fun w(msg: String) {
        val safe = emit("W", msg)
        runCatching { Log.w(TAG, safe) }
    }

    fun e(msg: String, t: Throwable? = null) {
        val safe = emit("E", msg)
        runCatching { Log.e(TAG, safe + (t?.let { " (${it.javaClass.simpleName})" } ?: "")) }
    }

    private fun emit(level: String, msg: String): String {
        val safe = sanitize(msg)
        val line = synchronized(lines) {
            val entry = "${fmt.format(Date())} $level $safe"
            lines.addLast(entry)
            while (lines.size > MAX_LINES) lines.removeFirst()
            entry
        }
        appendToFile("$level $safe")
        for (l in listeners) l(line)
        return safe
    }

    /** Mirror to disk so a session survives process restarts and can be inspected over adb. */
    private fun appendToFile(line: String) {
        val f = logFile ?: return
        if (f.length() > FILE_MAX) runCatching { f.delete() }
        val row = "${stamp.format(Date())} $line\n"
        runCatching { writer.execute { runCatching { f.appendText(row) } } }
    }

    fun addListener(l: (String) -> Unit) {
        listeners.add(l)
    }

    fun removeListener(l: (String) -> Unit) {
        listeners.remove(l)
    }

    fun snapshot(): List<String> = synchronized(lines) { lines.toList() }
}
