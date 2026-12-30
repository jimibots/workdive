package com.workdive.overlay.voice

import android.content.Context
import com.workdive.overlay.OverlayLog
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Feeds a bundled WAV straight into the recognizer, with no microphone involved.
 *
 * Used by the diagnostics page: it separates "the model is bad" from "the mic never heard
 * anything", which are otherwise hard to tell apart on a phone.
 */
object VoiceTest {
    /** Sample shipped in assets for this check. */
    private const val SAMPLE = "asr/sample-zh.wav"

    /** Returns (recognised text, error message); exactly one of them is set. */
    fun recognizeSample(context: Context): Pair<String, String?> {
        if (LocalAsr.recognizer(context) == null) {
            return "" to (LocalAsr.error() ?: "语音模型不可用")
        }
        val samples = runCatching { readWav(context, SAMPLE) }.getOrElse { e ->
            OverlayLog.w("VoiceTest read failed: ${e.javaClass.simpleName}")
            return "" to "测试音频读取失败（${e.javaClass.simpleName}）"
        }
        val (text, problem) = LocalAsr.transcribe(context, samples)
        OverlayLog.i("VoiceTest: ${text.ifBlank { problem ?: "(空)" }}")
        return if (text.isBlank()) "" to (problem ?: "没有识别出文字") else text to null
    }

    /** Read a 16-bit mono PCM wav from assets into [-1, 1] floats. */
    private fun readWav(context: Context, asset: String): FloatArray {
        val bytes = context.assets.open(asset).use { it.readBytes() }
        require(bytes.size > 44) { "too short" }
        val buf = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        // Walk the chunk list instead of assuming a 44-byte header.
        var pos = 12
        var sampleRate = 16_000
        var bits = 16
        var channels = 1
        var dataStart = -1
        var dataLen = 0
        while (pos + 8 <= bytes.size) {
            val id = String(bytes, pos, 4, Charsets.US_ASCII)
            val size = buf.getInt(pos + 4)
            when (id) {
                "fmt " -> {
                    channels = buf.getShort(pos + 10).toInt()
                    sampleRate = buf.getInt(pos + 12)
                    bits = buf.getShort(pos + 22).toInt()
                }
                "data" -> {
                    dataStart = pos + 8
                    dataLen = minOf(size, bytes.size - dataStart)
                    break
                }
            }
            pos += 8 + size + (size and 1)
        }
        require(dataStart >= 0 && dataLen > 0) { "no data chunk" }
        require(channels == 1 && bits == 16) { "expect mono 16-bit, got $channels ch/$bits bit" }
        require(sampleRate == LocalAsr.SAMPLE_RATE) { "expect 16 kHz, got $sampleRate" }

        val count = dataLen / 2
        val out = FloatArray(count)
        for (i in 0 until count) {
            out[i] = buf.getShort(dataStart + i * 2) / 32768.0f
        }
        return out
    }

    /** Whether the diagnostics button should be shown. */
    fun hasSample(context: Context): Boolean = runCatching {
        context.assets.open(SAMPLE).close()
        true
    }.getOrDefault(false)

    /** Copy of the sample for external inspection, if asked for. */
    fun sampleFile(context: Context): File = File(context.filesDir, "asr/sample-zh.wav")
}
