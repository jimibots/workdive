package com.workdive.overlay.voice

import android.content.Context
import com.k2fsa.sherpa.onnx.SileroVadModelConfig
import com.k2fsa.sherpa.onnx.Vad
import com.k2fsa.sherpa.onnx.VadModelConfig
import com.workdive.overlay.OverlayLog

/**
 * On-device voice activity detector (Silero VAD) for the live microphone loop.
 *
 * The model ships inside the APK under `assets/vad/silero_vad.onnx` (1.8 MB, MIT), so it needs
 * no download. sherpa-onnx's `Vad` accepts any chunk size, buffers internally and exposes
 * `isSpeechDetected()`; the endpointer only asks "is the speaker talking right now".
 *
 * Every method here is called from the recording thread only. When the native detector cannot
 * be created the caller keeps the old RMS threshold, so capture never breaks.
 */
class VoiceVad private constructor(
    private val vad: Vad,
    private val scratch: FloatArray,
) {
    /** Whether [samples] (16 kHz mono PCM16) currently contains speech. */
    fun isSpeech(samples: ShortArray, count: Int): Boolean {
        for (i in 0 until count) {
            scratch[i] = samples[i] / 32768.0f
        }
        return runCatching {
            vad.acceptWaveform(scratch.copyOf(count))
            // Segments are only a byproduct of detection; drain them so the native queue
            // does not grow across a long session.
            while (!vad.empty()) vad.pop()
            vad.isSpeechDetected()
        }.getOrElse { error ->
            OverlayLog.w("vad: ${error.javaClass.simpleName}")
            false
        }
    }

    fun release() {
        runCatching { vad.release() }
    }

    companion object {
        private const val MODEL_ASSET = "vad/silero_vad.onnx"

        /** Null when the bundled model is missing or the native detector refuses it. */
        fun open(context: Context): VoiceVad? = runCatching {
            val config = VadModelConfig(
                sileroVadModelConfig = SileroVadModelConfig(
                    model = MODEL_ASSET,
                    threshold = 0.5f,
                    minSilenceDuration = 0.05f,
                    minSpeechDuration = 0.05f,
                    windowSize = 512, // silero v5 requires 512 at 16 kHz
                    maxSpeechDuration = 30f,
                ),
                sampleRate = LocalAsr.SAMPLE_RATE,
                numThreads = 1,
                provider = "cpu",
                debug = false,
            )
            val vad = Vad(context.assets, config)
            VoiceVad(vad, FloatArray(VoiceInput.READ_POINTS))
        }.getOrNull()
    }
}
