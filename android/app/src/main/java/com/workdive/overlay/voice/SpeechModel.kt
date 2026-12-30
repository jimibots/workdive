package com.workdive.overlay.voice

import android.content.Context
import com.workdive.overlay.OverlayLog
import com.workdive.overlay.model.ChatClient
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import okhttp3.Call
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

/** Lifecycle of the on-device SenseVoice checkpoint. */
sealed class SpeechModelState {
    /** Not on disk yet and no download is running. */
    data object Missing : SpeechModelState()

    /** Bytes fetched so far out of [total] (model + tokens). */
    data class Downloading(val done: Long, val total: Long) : SpeechModelState() {
        val percent: Int
            get() = if (total > 0) ((done * 100) / total).toInt().coerceIn(0, 100) else 0
    }

    data object Ready : SpeechModelState()

    data class Failed(val reason: String) : SpeechModelState()
}

/**
 * Downloads the SenseVoice-Small int8 checkpoint after install.
 *
 * The model (228 MB ONNX + tokens.txt) is not shipped inside the APK: the app
 * fetches it into its private storage on first launch (and allows the user to
 * pause, resume, retry or delete it from Settings -> 语音识别). Files are
 * written to `<filesDir>/asr/<model>/` as `.part` and only renamed into place
 * after their size and SHA-256 match, so a half-downloaded file can never be
 * picked up by the recognizer. ModelScope (domestic CDN) is tried first, then
 * `hf-mirror.com`, then `huggingface.co`; a partial `.part` resumes with an
 * HTTP Range request, and a fresh model download splits into four parallel
 * Range connections because a single CDN connection is rate-limited.
 */
object SpeechModel {
    const val DIR = "asr/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
    const val MODEL = "model.int8.onnx"
    const val TOKENS = "tokens.txt"
    const val MODEL_BYTES = 239_233_841L
    const val TOKENS_BYTES = 315_894L
    const val TOTAL_BYTES = MODEL_BYTES + TOKENS_BYTES
    const val SIZE_LABEL = "228 MB"

    private const val MODEL_SHA = "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51"
    private const val TOKENS_SHA = "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc"

    /**
     * Mirrors of the same repo (identical file hashes): ModelScope (魔搭, domestic
     * CDN) first, then hf-mirror.com, then huggingface.co. OkHttp follows the
     * cross-host redirect each of these answers with.
     */
    val SOURCES = listOf(
        "https://www.modelscope.cn/models/pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue/resolve/master",
        "https://hf-mirror.com/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main",
        "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main",
    )

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _state = MutableStateFlow<SpeechModelState>(SpeechModelState.Missing)
    val state: StateFlow<SpeechModelState> = _state.asStateFlow()

    private var job: Job? = null
    @Volatile
    private var cancelled = false
    @Volatile
    private var active: Call? = null
    private val activeCalls = java.util.Collections.synchronizedList(mutableListOf<Call>())

    /** Parallel Range connections used for the 228 MB model (tokens stays single). */
    private const val CONNS = 4

    /** Test hook: when set, [parallelFetch] is skipped (single resumable stream only). */
    @Volatile
    var parallelFetch: Boolean = true

    private val http: OkHttpClient by lazy {
        OkHttpClient.Builder()
            .connectTimeout(20, TimeUnit.SECONDS)
            .readTimeout(60, TimeUnit.SECONDS)
            // Large file over a slow link: let the stream stall for a couple of minutes.
            .callTimeout(0, TimeUnit.SECONDS)
            .retryOnConnectionFailure(true)
            .build()
    }

    fun dir(context: Context): File = File(context.filesDir, DIR)
    fun modelFile(context: Context): File = File(dir(context), MODEL)
    fun tokensFile(context: Context): File = File(dir(context), TOKENS)

    /** True when both files are on disk with their exact expected sizes. */
    fun isReady(context: Context): Boolean =
        modelFile(context).let { it.isFile && it.length() == MODEL_BYTES } &&
            tokensFile(context).let { it.isFile && it.length() == TOKENS_BYTES }

    fun downloading(): Boolean = job?.isActive == true

    /** Sync the published state with what is actually on disk (call on app start). */
    fun refresh(context: Context) {
        if (job?.isActive == true) return
        _state.value = if (isReady(context)) SpeechModelState.Ready else SpeechModelState.Missing
    }

    /** Start (or resume) the background download. No-op when ready or already running. */
    fun start(context: Context) {
        val app = context.applicationContext
        if (job?.isActive == true) return
        if (isReady(app)) {
            _state.value = SpeechModelState.Ready
            return
        }
        cancelled = false
        _state.value = SpeechModelState.Downloading(partialBytes(app), TOTAL_BYTES)
        job = scope.launch {
            runCatching { fetch(app) }
                .onSuccess {
                    _state.value = SpeechModelState.Ready
                    OverlayLog.i("speech model ready (${SIZE_LABEL})")
                }
                .onFailure { e ->
                    if (cancelled) {
                        _state.value = SpeechModelState.Missing
                        OverlayLog.i("speech model download paused")
                    } else {
                        val why = friendly(e)
                        _state.value = SpeechModelState.Failed(why)
                        OverlayLog.w("speech model download failed: ${e.javaClass.simpleName}: ${e.message?.take(140)}")
                    }
                }
        }
    }

    /** Stop the running download; the `.part` file stays so it can resume later. */
    fun pause() {
        cancelled = true
        active?.cancel()
        active = null
        synchronized(activeCalls) {
            activeCalls.forEach { runCatching { it.cancel() } }
            activeCalls.clear()
        }
        job?.cancel()
        job = null
        _state.value = SpeechModelState.Missing
    }

    /** Remove the checkpoint (and any partial download). */
    fun delete(context: Context) {
        pause()
        runCatching { dir(context).deleteRecursively() }
        _state.value = SpeechModelState.Missing
        LocalAsr.release()
        OverlayLog.i("speech model deleted")
    }

    private fun partialBytes(context: Context): Long {
        val dir = dir(context)
        val model = File(dir, "$MODEL.part").let { if (it.isFile) it.length() else 0L }
        val tokens = File(dir, "$TOKENS.part").let { if (it.isFile) it.length() else 0L }
        val doneTokens = tokensFile(context).let { if (it.isFile && it.length() == TOKENS_BYTES) TOKENS_BYTES else tokens }
        return (doneTokens.coerceAtMost(TOKENS_BYTES) + model.coerceAtMost(MODEL_BYTES))
            .coerceAtMost(TOTAL_BYTES)
    }

    private suspend fun fetch(context: Context) {
        val dir = dir(context).apply { mkdirs() }
        var last: Throwable? = null
        for (base in SOURCES) {
            if (cancelled) throw IOException("paused")
            try {
                var doneTokens = if (tokensFile(context).let { it.isFile && it.length() == TOKENS_BYTES }) {
                    TOKENS_BYTES
                } else {
                    0L
                }
                doneTokens = downloadFile(
                    url = "$base/$TOKENS",
                    target = File(dir, TOKENS),
                    expected = TOKENS_BYTES,
                    sha = TOKENS_SHA,
                    offset = 0L,
                    onProgress = { if (it != doneTokens) { doneTokens = it; publish(it, MODEL_BYTES) } },
                )
                _state.value = SpeechModelState.Downloading(doneTokens, TOTAL_BYTES)
                val model = File(dir, MODEL)
                val part = File(dir, "$MODEL.part")
                // One CDN connection is throttled; four Range connections pull
                // the 228 MB graph several times faster. A resumed .part or a
                // host that rejects Range falls back to the single stream.
                val resumed = part.isFile && (part.length() in 1 until MODEL_BYTES)
                if (parallelFetch && !resumed && !(model.isFile && model.length() == MODEL_BYTES)) {
                    val ok = parallelFetch(base, part, doneTokens)
                    if (ok) return
                }
                downloadFile(
                    url = "$base/$MODEL",
                    target = model,
                    expected = MODEL_BYTES,
                    sha = MODEL_SHA,
                    offset = doneTokens,
                    onProgress = { _state.value = SpeechModelState.Downloading(it, TOTAL_BYTES) },
                )
                return
            } catch (e: IOException) {
                if (cancelled) throw e
                last = e
                OverlayLog.w("speech model source failed: ${base.substringBefore("/csukuangfj")}: ${e.message?.take(100)}")
            }
        }
        throw last ?: IOException("没有可用的下载源")
    }

    /**
     * Fetch the model as [CONNS] parallel HTTP range requests into `part`.
     * Returns true only when every slice arrived complete and the whole file
     * matches [MODEL_SHA]; false means the caller should use the single-stream
     * download (non-Range host, a dead segment, or checksum mismatch).
     */
    private fun parallelFetch(base: String, part: File, offset: Long): Boolean {
        val segDir = File(part.parentFile, "${MODEL}.seg").apply { deleteRecursively(); mkdirs() }
        val chunk = (MODEL_BYTES + CONNS - 1) / CONNS  // 59,808,461 bytes per slice
        val slices = (0 until CONNS).map { i ->
            val start = i * chunk
            val end = minOf(start + chunk - 1, MODEL_BYTES - 1)
            Triple(i, start, end)
        }
        val latch = java.util.concurrent.CountDownLatch(CONNS)
        val failed = java.util.concurrent.atomic.AtomicBoolean(false)
        val fetched = java.util.concurrent.atomic.AtomicLong(0)
        for ((i, start, end) in slices) {
            Thread {
                try {
                    val request = Request.Builder()
                        .url("$base/$MODEL")
                        .header("User-Agent", ChatClient.USER_AGENT)
                        .header("Range", "bytes=$start-$end")
                        .build()
                    val call = http.newCall(request)
                    activeCalls.add(call)
                    try {
                        call.execute().use { resp ->
                            if (resp.code != 206) throw IOException("HTTP ${resp.code}")
                            val body = resp.body ?: throw IOException("空响应")
                            File(segDir, i.toString()).outputStream().use { out ->
                                body.byteStream().use { input ->
                                    val buf = ByteArray(128 * 1024)
                                    while (true) {
                                        if (cancelled) throw IOException("paused")
                                        val n = input.read(buf)
                                        if (n < 0) break
                                        out.write(buf, 0, n)
                                        val total = fetched.addAndGet(n.toLong())
                                        if (total / (2 shl 20) != (total - n) / (2 shl 20)) {
                                            _state.value = SpeechModelState.Downloading(offset + total, TOTAL_BYTES)
                                        }
                                    }
                                }
                            }
                        }
                    } finally {
                        activeCalls.remove(call)
                    }
                } catch (e: Exception) {
                    failed.set(true)
                    if (!cancelled) OverlayLog.w("speech model slice $i failed: ${e.message?.take(80)}")
                } finally {
                    latch.countDown()
                }
            }.also { it.isDaemon = true }.start()
        }
        latch.await()
        if (cancelled) return false
        if (failed.get()) { segDir.deleteRecursively(); return false }

        // Assemble slices in order, publishing progress every few MB.
        val assembled = File(part.parentFile, "${MODEL}.assemble")
        assembled.delete()
        var done = offset
        var lastPublished = -1L
        var assembleFailed = false
        assembled.outputStream().use { out ->
            for ((i, start, end) in slices) {
                val want = end - start + 1
                val seg = File(segDir, i.toString())
                if (!seg.isFile || seg.length() != want) {
                    assembleFailed = true
                    break
                }
                seg.inputStream().use { input ->
                    val buf = ByteArray(1 shl 20)
                    while (true) {
                        if (cancelled) {
                            assembleFailed = true
                            break
                        }
                        val n = input.read(buf)
                        if (n < 0) break
                        out.write(buf, 0, n)
                        done += n
                        if (done / (1 shl 20) != lastPublished) {
                            lastPublished = done / (1 shl 20)
                            _state.value = SpeechModelState.Downloading(done, TOTAL_BYTES)
                        }
                    }
                }
                if (assembleFailed) break
            }
        }
        segDir.deleteRecursively()
        if (assembleFailed) {
            assembled.delete()
            return false
        }
        if (assembled.length() != MODEL_BYTES || sha256(assembled) != MODEL_SHA) {
            assembled.delete()
            return false
        }
        if (!assembled.renameTo(part)) {
            assembled.delete()
            return false
        }
        val target = File(part.parentFile, MODEL)
        if (part.length() != MODEL_BYTES || !part.renameTo(target)) {
            part.delete()
            return false
        }
        _state.value = SpeechModelState.Downloading(TOTAL_BYTES, TOTAL_BYTES)
        return true
    }

    private fun publish(done: Long, total: Long) {
        _state.value = SpeechModelState.Downloading(done, total)
    }

    /**
     * Download one file with resume + size/SHA-256 verification, reporting
     * `offset + bytes` to [onProgress]. Returns `offset + expected`.
     */
    private fun downloadFile(
        url: String,
        target: File,
        expected: Long,
        sha: String,
        offset: Long,
        onProgress: (Long) -> Unit,
    ): Long {
        if (cancelled) throw IOException("paused")
        if (target.isFile && target.length() == expected && sha256(target) == sha) return offset + expected
        val part = File(target.parentFile, "${target.name}.part")
        if (part.isFile && part.length() > expected) part.delete()
        val existing = if (part.isFile) part.length() else 0L
        val request = Request.Builder()
            .url(url)
            .header("User-Agent", ChatClient.USER_AGENT)
            .apply { if (existing > 0) header("Range", "bytes=$existing-") }
            .build()
        val call = http.newCall(request)
        active = call
        try {
            call.execute().use { resp ->
                if (resp.code != 200 && resp.code != 206) throw IOException("HTTP ${resp.code}")
                // A 200 to a Range request means the mirror ignored it: start over.
                val append = resp.code == 206 && existing > 0
                val body = resp.body ?: throw IOException("空响应")
                var done = if (append) existing else 0L
                if (!append) part.delete()
                var lastPublished = -1L
                FileOutputStream(part, append).use { out ->
                    body.byteStream().use { input ->
                        val buf = ByteArray(128 * 1024)
                        while (true) {
                            if (cancelled) throw IOException("paused")
                            val n = input.read(buf)
                            if (n < 0) break
                            out.write(buf, 0, n)
                            done += n
                            // Throttle state updates to ~1 MB steps.
                            if (done / (1 shl 20) != lastPublished) {
                                lastPublished = done / (1 shl 20)
                                onProgress(offset + done)
                            }
                        }
                    }
                }
                if (done != expected) {
                    part.delete()
                    throw IOException("文件大小不符（$done/$expected）")
                }
                onProgress(offset + done)
            }
        } catch (e: IOException) {
            if (cancelled) throw IOException("paused", e)
            throw e
        } finally {
            if (active === call) active = null
        }
        val digest = sha256(part)
        if (digest != sha) {
            part.delete()
            throw IOException("校验失败（sha256 不符）")
        }
        if (!part.renameTo(target)) {
            part.delete()
            throw IOException("无法写入模型文件")
        }
        return offset + expected
    }

    private fun sha256(file: File): String = try {
        val md = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buf = ByteArray(1 shl 20)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                md.update(buf, 0, n)
            }
        }
        md.digest().joinToString("") { "%02x".format(it) }
    } catch (e: IOException) {
        ""
    }

    private fun friendly(e: Throwable): String {
        val msg = e.message.orEmpty()
        return when {
            msg.startsWith("HTTP ") -> "服务器返回 ${msg.removePrefix("HTTP ")}"
            msg.contains("校验失败") -> "文件校验失败，请重试"
            msg.contains("大小不符") -> "下载不完整，请重试"
            msg.contains("Unable to resolve host", true) ||
                msg.contains("Failed to connect", true) ||
                msg.contains("timeout", true) ||
                msg.contains("timed out", true) -> "网络不可用，请检查网络后重试"
            else -> msg.ifBlank { e.javaClass.simpleName }
        }
    }

    /** Label shown in Settings -> 语音识别 and on the settings row. */
    fun label(s: SpeechModelState): String = when (s) {
        is SpeechModelState.Ready -> "已下载"
        is SpeechModelState.Downloading -> "下载中 ${s.percent}%"
        is SpeechModelState.Failed -> "下载失败"
        is SpeechModelState.Missing -> "未下载"
    }
}
