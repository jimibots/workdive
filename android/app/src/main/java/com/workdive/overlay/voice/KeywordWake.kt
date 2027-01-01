package com.workdive.overlay.voice

import android.content.Context
import android.content.res.AssetManager
import com.k2fsa.sherpa.onnx.FeatureConfig
import com.k2fsa.sherpa.onnx.KeywordSpotter
import com.k2fsa.sherpa.onnx.KeywordSpotterConfig
import com.k2fsa.sherpa.onnx.OnlineModelConfig
import com.k2fsa.sherpa.onnx.OnlineStream
import com.k2fsa.sherpa.onnx.OnlineTransducerModelConfig
import com.workdive.overlay.OverlayLog
import java.io.File

/**
 * On-device acoustic wake word (sherpa-onnx KeywordSpotter, zipformer zh-en 3M).
 *
 * The four model files ship inside the APK under `assets/kws/` (about 5.5 MB)
 * and are copied to `<filesDir>/kws/` on first use, because the sherpa-onnx JNI
 * only reads model files from real paths. The spotter does not transcribe and
 * never leaves the device: it answers "was one of the built-in wake words
 * spoken?" and nothing else.
 *
 * The word list mirrors the desktop `src/models/speech/kws.rs` table. Custom
 * words are not supported: the model needs phoneme tokens that cannot be
 * produced on device.
 */
object KeywordWake {
    const val DIR = "kws"
    private const val ASSET_DIR = "kws"

    /** Files the spotter loads; copied from assets the first time. */
    val FILES = arrayOf(
        "encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
        "decoder-epoch-13-avg-2-chunk-16-left-64.onnx",
        "joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
        "tokens.txt",
    )

    /** Built-in phrases: display text -> keyword token line (`@text` suffix). */
    val BUILTIN: List<Pair<String, String>> = listOf(
        "你好小迪" to "n ǐ h ǎo x iǎo d í @你好小迪",
        "嗨小迪" to "h āi x iǎo d í @嗨小迪",
        "小迪小迪" to "x iǎo d í x iǎo d í @小迪小迪",
        "你好助手" to "n ǐ h ǎo zh ù sh ǒu @你好助手",
        "你好戴夫" to "n ǐ h ǎo d ài f ū @你好戴夫",
        "嗨戴夫" to "h āi d ài f ū @嗨戴夫",
        "Hey Dive" to "HH EY1 D AY1 V @Hey Dive",
    )

    private const val KEYWORDS_FILE = "keywords.txt"

    fun isBuiltin(word: String): Boolean =
        BUILTIN.any { it.first.equals(word.trim(), ignoreCase = true) }

    /** Normalized display text for a configured word. */
    fun displayName(word: String): String =
        BUILTIN.firstOrNull { it.first.equals(word.trim(), ignoreCase = true) }?.first ?: word.trim()

    /** The `keywords.txt` payload for a set of words; null when any word is unknown. */
    fun keywordLines(words: List<String>): String? {
        val lines = LinkedHashSet<String>()
        for (word in words) {
            val line = BUILTIN.firstOrNull { it.first.equals(word.trim(), ignoreCase = true) }?.second
                ?: return null
            lines.add(line)
        }
        if (lines.isEmpty()) return null
        return lines.joinToString("\n", postfix = "\n")
    }

    /** Directory holding the copied model files. */
    fun dir(context: Context): File = File(context.filesDir, DIR)

    /** Copy the packaged model files into private storage once. Returns why on failure. */
    @Synchronized
    fun install(context: Context): String? {
        val dir = dir(context)
        return runCatching {
            dir.mkdirs()
            for (name in FILES) {
                val target = File(dir, name)
                val wanted = context.assets.open("$ASSET_DIR/$name").use { it.readBytes() }
                if (!target.isFile || target.length() != wanted.size.toLong()) {
                    val tmp = File(dir, ".$name.tmp")
                    tmp.writeBytes(wanted)
                    if (!tmp.renameTo(target)) {
                        tmp.delete()
                        return "无法写入 ${target.name}"
                    }
                }
            }
            null
        }.getOrElse { e ->
            OverlayLog.w("kws install failed: ${e.javaClass.simpleName}")
            "唤醒模型安装失败（${e.javaClass.simpleName}）"
        }
    }

    /** True when every model file already sits in private storage. */
    fun isInstalled(context: Context): Boolean = FILES.all { File(dir(context), it).isFile }

}

/**
 * One streaming spotter and its stream. Not thread-safe: the wake service owns
 * a single instance on its recording thread.
 */
class KeywordGate(context: Context, words: List<String>, threshold: Float = 0.25f) {
    private val spotter: KeywordSpotter
    private var stream: OnlineStream

    init {
        val keywords = KeywordWake.keywordLines(words)
            ?: throw IllegalArgumentException("no built-in wake words")
        val dir = KeywordWake.dir(context)
        val config = KeywordSpotterConfig(
            featConfig = FeatureConfig(sampleRate = 16_000, featureDim = 80),
            modelConfig = OnlineModelConfig(
                transducer = OnlineTransducerModelConfig(
                    encoder = File(dir, KeywordWake.FILES[0]).absolutePath,
                    decoder = File(dir, KeywordWake.FILES[1]).absolutePath,
                    joiner = File(dir, KeywordWake.FILES[2]).absolutePath,
                ),
                tokens = File(dir, KeywordWake.FILES[3]).absolutePath,
                numThreads = 1,
                debug = false,
                modelType = "zipformer2",
            ),
            maxActivePaths = 4,
            keywordsFile = File(dir, "keywords.txt").also { it.writeText(keywords) }.absolutePath,
            keywordsScore = 1.0f,
            keywordsThreshold = threshold,
            numTrailingBlanks = 1,
        )
        spotter = KeywordSpotter(assetManager = null as AssetManager?, config = config)
        stream = spotter.createStream()
    }

    /**
     * Feed a chunk of 16 kHz mono samples. Returns the display text of a hit,
     * or null. After a hit the stream is reset so the rest of the sentence
     * cannot trigger the same word again.
     */
    fun push(samples: FloatArray, read: Int = samples.size): String? {
        if (read <= 0) return null
        var hit: String? = null
        stream.acceptWaveform(samples.copyOf(read), 16_000)
        while (spotter.isReady(stream)) {
            spotter.decode(stream)
            val result = spotter.getResult(stream)
            val keyword = result?.keyword?.trim().orEmpty()
            if (keyword.isNotEmpty()) {
                hit = keyword
                spotter.reset(stream)
            }
        }
        return hit
    }

    fun release() {
        runCatching { stream.release() }
        runCatching { spotter.release() }
    }

    companion object {
        /** Resident static model files are enough: build a gate from private storage. */
        fun open(context: Context, words: List<String>, threshold: Float = 0.25f): KeywordGate? {
            val problem = KeywordWake.install(context)
            if (problem != null) {
                OverlayLog.w("kws: $problem")
                return null
            }
            return runCatching { KeywordGate(context, words, threshold) }
                .onFailure { OverlayLog.w("kws init failed: ${it.javaClass.simpleName}") }
                .getOrNull()
        }
    }
}
