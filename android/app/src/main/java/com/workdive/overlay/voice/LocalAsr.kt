package com.workdive.overlay.voice

import android.content.Context
import com.k2fsa.sherpa.onnx.FeatureConfig
import com.k2fsa.sherpa.onnx.OfflineModelConfig
import com.k2fsa.sherpa.onnx.OfflineRecognizer
import com.k2fsa.sherpa.onnx.OfflineRecognizerConfig
import com.k2fsa.sherpa.onnx.OfflineSenseVoiceModelConfig
import com.workdive.overlay.OverlayLog
import java.io.File

/**
 * On-device speech recognition with SenseVoice-Small (int8).
 *
 * SenseVoice is non-streaming: it transcribes a whole utterance at once, which is exactly
 * what a spoken instruction is. Compared with the earlier streaming zipformer-14M it is much
 * more accurate on accented or fast Mandarin, adds punctuation, and also understands
 * Cantonese, English, Japanese and Korean.
 *
 * The checkpoint is **not shipped inside the APK**: [SpeechModel] downloads it into
 * `<filesDir>/asr/<model>/` after install (228 MB), and the recognizer is built from those
 * files (sherpa-onnx's JNI layer needs real file paths). Until the download finishes,
 * [ensureModel] returns a short reason so callers can point the user at Settings -> 语音识别.
 *
 * sherpa-onnx stays pinned to 1.11.2: the 2.x line refuses these ONNX exports.
 */
object LocalAsr {
    const val SAMPLE_RATE = 16_000

    @Volatile
    private var recognizer: OfflineRecognizer? = null

    @Volatile
    private var loadError: String? = null

    fun modelDir(context: Context): File = SpeechModel.dir(context)

    /** Both model files are on disk with the expected sizes. */
    fun isReady(context: Context): Boolean = SpeechModel.isReady(context)

    /**
     * Null when the recognizer can be built; otherwise a short reason (most often
     * "模型未下载"). Never touches the network — [SpeechModel] owns the download.
     */
    fun ensureModel(context: Context): String? {
        if (!isReady(context)) {
            return "语音模型未下载（约 ${SpeechModel.SIZE_LABEL}），请在「设置 → 语音识别」中下载"
        }
        return null
    }

    /** Build (or reuse) the recognizer. Blocking: call from IO. */
    @Synchronized
    fun recognizer(context: Context): OfflineRecognizer? {
        recognizer?.let { return it }
        ensureModel(context)?.let {
            loadError = it
            return null
        }
        return runCatching {
            val dir = modelDir(context)
            val config = OfflineRecognizerConfig(
                featConfig = FeatureConfig(sampleRate = SAMPLE_RATE, featureDim = 80),
                modelConfig = OfflineModelConfig(
                    senseVoice = OfflineSenseVoiceModelConfig(
                        model = File(dir, SpeechModel.MODEL).absolutePath,
                        // "auto" detects Mandarin/Cantonese/English/Japanese/Korean per utterance.
                        language = "auto",
                        useInverseTextNormalization = true,
                    ),
                    tokens = File(dir, SpeechModel.TOKENS).absolutePath,
                    numThreads = 2,
                    debug = false,
                    modelType = "sense_voice",
                ),
            )
            OfflineRecognizer(assetManager = null, config = config).also {
                recognizer = it
                loadError = null
                OverlayLog.i("LocalAsr recognizer loaded (sense_voice)")
            }
        }.getOrElse { e ->
            loadError = "语音模型加载失败（${e.javaClass.simpleName}）"
            OverlayLog.w("LocalAsr init failed: ${e.javaClass.simpleName}: ${e.message?.take(140)}")
            null
        }
    }

    /**
     * Transcribe one utterance of 16 kHz mono floats. Returns (text, error).
     * Serialized so an interim decode (streaming caption) never races the final decode.
     */
    fun transcribe(context: Context, samples: FloatArray): Pair<String, String?> {
        val r = recognizer(context) ?: return "" to (loadError ?: "语音模型不可用")
        return synchronized(decodeLock) {
            val stream = runCatching { r.createStream() }.getOrNull()
                ?: return@synchronized "" to "识别器启动失败"
            try {
                stream.acceptWaveform(samples, SAMPLE_RATE)
                r.decode(stream)
                val text = runCatching { r.getResult(stream).text }.getOrDefault("").trim()
                if (text.isEmpty()) "" to "没有听清" else text to null
            } finally {
                runCatching { stream.release() }
            }
        }
    }

    private val decodeLock = Any()

    fun error(): String? = loadError

    fun release() {
        runCatching { recognizer?.release() }
        recognizer = null
    }

    fun isLoaded(): Boolean = recognizer != null

    /** Readiness text for the diagnostics page. */
    fun describe(context: Context): String = when {
        isLoaded() -> "SenseVoice 已加载"
        loadError != null -> loadError!!
        isReady(context) -> "SenseVoice 模型就绪（未加载）"
        else -> "模型未下载（约 ${SpeechModel.SIZE_LABEL}）"
    }
}
