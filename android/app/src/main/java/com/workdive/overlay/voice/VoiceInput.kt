package com.workdive.overlay.voice

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import com.workdive.overlay.OverlayLog
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs
import kotlin.math.max

/**
 * Records one utterance from the microphone and hands the samples to SenseVoice.
 *
 * Self-contained by design: the system SpeechRecognizer is unusable on some ROMs (their only
 * RecognitionService answers to the vendor assistant), so recording and recognition both
 * happen here and no vendor component can block them.
 *
 * SenseVoice is non-streaming, but while the user is still speaking a helper thread decodes
 * a sliding tail window every ~0.5 s and reports the text through [onPartial], so the home
 * page shows the transcript within a few hundred milliseconds instead of only after the pause.
 */
object VoiceInput {
    internal const val READ_POINTS = 2048          // ~128 ms per chunk at 16 kHz

    /** Trailing silence that ends the utterance. */
    const val END_SILENCE_MS = 900L
    /** Give up when nobody starts speaking. */
    const val START_TIMEOUT_MS = 6_000L
    /** Hard cap so a noisy room cannot record forever. */
    const val MAX_UTTERANCE_MS = 15_000L
    /**
     * Confirmed voice needed before the recording counts as speech and captions start.
     * Silero VAD already requires ~50 ms; this adds margin against a single frame of noise.
     */
    const val MIN_SPEECH_MS = 150L
    /** Mean absolute amplitude below this counts as silence. */
    const val SILENCE_RMS = 0.012f
    /** Leading pad keeps the acoustic front end from clipping the first syllable. */
    const val LEAD_PAD_MS = 200L
    /** Trailing pad lets the last syllable decode cleanly. */
    const val TAIL_PAD_MS = 300L

    /** First interim decode once the microphone has been open this long. */
    const val PARTIAL_FIRST_MS = 350L
    /** Minimum gap between two interim decodes. */
    const val PARTIAL_INTERVAL_MS = 500L
    /** Interim decodes only look at the last this many milliseconds of audio. */
    const val PARTIAL_WINDOW_MS = 7_000L

    /** Why the recorder should stop, given the running counters. */
    enum class Stop { NONE, START_TIMEOUT, END_SILENCE, MAX_LENGTH }

    fun stopReason(heardSpeech: Boolean, silentMs: Long, elapsedMs: Long): Stop = when {
        !heardSpeech && elapsedMs > START_TIMEOUT_MS -> Stop.START_TIMEOUT
        heardSpeech && silentMs > END_SILENCE_MS -> Stop.END_SILENCE
        elapsedMs > MAX_UTTERANCE_MS -> Stop.MAX_LENGTH
        else -> Stop.NONE
    }

    /**
     * Whether an interim decode is due. [heardSpeech] gates it so a silent room never burns
     * decodes; [elapsedMs] is how long the microphone has been open (silence included, so the
     * first caption can land while the first syllable is still in flight); [lastDecodeMs] is
     * the same clock at the previous decode (-1 = none). A decode still running ([busy]) skips
     * the tick instead of piling up work.
     */
    fun interimDue(heardSpeech: Boolean, elapsedMs: Long, lastDecodeMs: Long, busy: Boolean): Boolean {
        if (!heardSpeech || busy) return false
        if (lastDecodeMs < 0) return elapsedMs >= PARTIAL_FIRST_MS
        return elapsedMs - lastDecodeMs >= PARTIAL_INTERVAL_MS
    }

    data class Result(val text: String?, val reason: String?)

    fun hasMicPermission(context: Context): Boolean =
        context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    /**
     * Record one utterance and transcribe it. [onLevel] drives the UI meter; [onPartial]
     * receives interim text while the speaker is still talking. The authoritative text is
     * returned after the trailing silence, because SenseVoice is non-streaming.
     */
    /** Serialises microphone ownership: the agent's own `wait for user` must not collide with a turn. */
    private val micLock = kotlinx.coroutines.sync.Mutex()

    suspend fun listen(
        context: Context,
        onLevel: (Float) -> Unit = {},
        onRecording: () -> Unit = {},
        onPartial: (String) -> Unit = {},
    ): Result = micLock.withLock { listenLocked(context, onLevel, onRecording, onPartial) }

    private suspend fun listenLocked(
        context: Context,
        onLevel: (Float) -> Unit,
        onRecording: () -> Unit,
        onPartial: (String) -> Unit,
    ): Result = withContext(Dispatchers.IO) {
        if (!hasMicPermission(context)) return@withContext Result(null, "没有录音权限")
        // Start the microphone right away and load the 228 MB recognizer in parallel: waiting
        // for it first would swallow the first syllables and delay the first visible text.
        if (!LocalAsr.isLoaded()) {
            if (!LocalAsr.isReady(context)) {
                return@withContext Result(
                    null,
                    LocalAsr.error() ?: "语音模型未下载（约 ${SpeechModel.SIZE_LABEL}），请在「设置 → 语音识别」中下载",
                )
            }
            Thread({ LocalAsr.recognizer(context) }, "wd-asr-load").apply { isDaemon = true }.start()
        }

        val minBuffer = AudioRecord.getMinBufferSize(
            LocalAsr.SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        val bufferSize = max(minBuffer, READ_POINTS * 2 * 4)
        val record = runCatching {
            AudioRecord(
                MediaRecorder.AudioSource.VOICE_RECOGNITION,
                LocalAsr.SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
                bufferSize,
            )
        }.getOrNull() ?: return@withContext Result(null, "无法打开麦克风")

        if (record.state != AudioRecord.STATE_INITIALIZED) {
            runCatching { record.release() }
            return@withContext Result(null, "麦克风初始化失败")
        }

        val collected = ArrayList<Float>(LocalAsr.SAMPLE_RATE * 4)
        // Leading silence: keeps the first syllable inside the receptive field.
        repeat((LocalAsr.SAMPLE_RATE * LEAD_PAD_MS / 1000).toInt()) { collected.add(0f) }

        // Silero VAD decides what counts as speech; the RMS threshold below is
        // only the fallback when the bundled model cannot be opened.
        val vad = VoiceVad.open(context)
        if (vad == null) OverlayLog.w("vad: unavailable, using RMS gate")

        val pcm = ShortArray(READ_POINTS)
        var heardSpeech = false
        var voicedMs = 0L
        var silentMs = 0L
        var elapsedMs = 0L
        var lastInterimMs = -1L
        var started = false
        var timedOut = false

        // Interim captions: decode a tail window on a helper thread while recording goes on.
        val closed = AtomicBoolean(false)
        val busy = AtomicBoolean(false)
        val decoder = Executors.newSingleThreadExecutor { r ->
            Thread(r, "wd-partial-asr").apply { isDaemon = true }
        }
        var lastPartial = ""
        fun scheduleInterim() {
            if (closed.get() || busy.get()) return
            val window = synchronized(collected) {
                val total = collected.size
                val maxSamples = (LocalAsr.SAMPLE_RATE * PARTIAL_WINDOW_MS / 1000).toInt()
                val from = maxOf(0, total - maxSamples)
                FloatArray(total - from) { i -> collected[from + i] }
            }
            busy.set(true)
            try {
                decoder.execute {
                    try {
                        if (closed.get()) return@execute
                        val (text, problem) = LocalAsr.transcribe(context, window)
                        if (closed.get() || problem != null) return@execute
                        val clean = text.trim()
                        if (TranscriptFilter.meaningful(clean) && clean != lastPartial) {
                            lastPartial = clean
                            onPartial(clean)
                        }
                    } catch (t: Throwable) {
                        OverlayLog.w("voice: interim failed (${t.javaClass.simpleName})")
                    } finally {
                        busy.set(false)
                    }
                }
            } catch (t: Throwable) {
                busy.set(false)
            }
        }

        try {
            record.startRecording()
            started = true
            onRecording()
            OverlayLog.i("voice: recording")
            while (true) {
                val read = record.read(pcm, 0, pcm.size)
                if (read <= 0) {
                    if (read < 0) break
                    continue
                }
                var sum = 0.0f
                synchronized(collected) {
                    for (i in 0 until read) {
                        val v = pcm[i] / 32768.0f
                        collected.add(v)
                        sum += abs(v)
                    }
                }
                val rms = sum / read
                // 0.012 (silence floor) .. 0.25 (loud speech) mapped to 0..1 for the meter.
                onLevel(((rms - SILENCE_RMS) / 0.24f).coerceIn(0f, 1f))
                val loud = vad?.isSpeech(pcm, read) ?: (rms > SILENCE_RMS)
                val chunkMs = read * 1000L / LocalAsr.SAMPLE_RATE

                if (loud) voicedMs += chunkMs
                // A stray click or a single noisy frame is not an utterance; wait for
                // MIN_SPEECH_MS of confirmed voice before treating it as someone speaking.
                if (loud && !heardSpeech && voicedMs >= MIN_SPEECH_MS) {
                    heardSpeech = true
                    OverlayLog.i("voice: speech detected")
                }
                silentMs = if (loud) 0L else silentMs + chunkMs
                elapsedMs += chunkMs
                if (interimDue(heardSpeech, elapsedMs, lastInterimMs, busy.get())) {
                    lastInterimMs = elapsedMs
                    scheduleInterim()
                }

                when (stopReason(heardSpeech, silentMs, elapsedMs)) {
                    Stop.START_TIMEOUT -> {
                        timedOut = true
                        break
                    }
                    Stop.END_SILENCE, Stop.MAX_LENGTH -> break
                    Stop.NONE -> Unit
                }
            }
        } catch (e: Exception) {
            OverlayLog.w("voice: ${e.javaClass.simpleName}")
            return@withContext Result(null, "录音失败（${e.javaClass.simpleName}）")
        } finally {
            if (started) runCatching { record.stop() }
            runCatching { record.release() }
            vad?.release()
            onLevel(0f)
            closed.set(true)
            runCatching { decoder.shutdown() }
        }

        if (timedOut && !heardSpeech) return@withContext Result(null, "没有听到说话")
        if (collected.size < LocalAsr.SAMPLE_RATE / 4) {
            return@withContext Result(null, "没有听清，请再说一次")
        }
        repeat((LocalAsr.SAMPLE_RATE * TAIL_PAD_MS / 1000).toInt()) { collected.add(0f) }

        OverlayLog.i("voice: recognising ${collected.size * 1000 / LocalAsr.SAMPLE_RATE} ms")
        val (text, problem) = LocalAsr.transcribe(context, collected.toFloatArray())
        delay(60)
        when {
            problem != null -> Result(null, if (heardSpeech) "没有听清，请再说一次" else problem)
            // SenseVoice invents "." / "okay" / "yes" for a cough, noise or a room sound; never
            // submit those as an instruction.
            !TranscriptFilter.meaningful(text) -> Result(null, "没有听清，请再说一次")
            else -> Result(text, null)
        }
    }

    fun isAvailable(context: Context): Boolean =
        Build.VERSION.SDK_INT >= 24 && hasMicPermission(context) &&
            (LocalAsr.isReady(context) || LocalAsr.isLoaded())
}
