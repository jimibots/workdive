package com.workdive.overlay.model

import android.content.Context
import android.content.SharedPreferences
import com.workdive.overlay.BuildConfig

/**
 * OpenAI-compatible chat endpoint + model id + API key, editable from the in-app
 * settings page. Nothing here is written to logs or exported off the device.
 */
data class ModelConfig(
    val endpoint: String,
    val model: String,
    val apiKey: String,
) {
    fun normalized(): ModelConfig = ModelConfig(
        endpoint = endpoint.trim(),
        model = model.trim(),
        apiKey = apiKey.trim(),
    )
    val isComplete: Boolean
        get() = endpoint.isNotBlank() && model.isNotBlank() && apiKey.isNotBlank()
}

object ModelConfigStore {
    private const val PREFS = "workdive_model_config"
    private const val KEY_ENDPOINT = "endpoint"
    private const val KEY_MODEL = "model"
    private const val KEY_API_KEY = "api_key"

    /** Default model a fresh install talks to. */
    fun defaults(): ModelConfig = ModelConfig(
        endpoint = BuildConfig.DEFAULT_MODEL_ENDPOINT,
        model = BuildConfig.DEFAULT_MODEL_ID,
        apiKey = BuildConfig.DEFAULT_MODEL_API_KEY,
    ).normalized()

    private fun prefs(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    /** Saved overrides layered on the build-time defaults; empty fields fall back. */
    fun load(context: Context): ModelConfig {
        val base = defaults()
        val p = prefs(context)
        return ModelConfig(
            endpoint = p.getString(KEY_ENDPOINT, null)?.takeIf { it.isNotBlank() } ?: base.endpoint,
            model = p.getString(KEY_MODEL, null)?.takeIf { it.isNotBlank() } ?: base.model,
            apiKey = p.getString(KEY_API_KEY, null)?.takeIf { it.isNotBlank() } ?: base.apiKey,
        ).normalized()
    }

    fun save(context: Context, config: ModelConfig): Boolean {
        val c = config.normalized()
        if (!validEndpoint(c.endpoint)) return false
        return prefs(context).edit()
            .putString(KEY_ENDPOINT, c.endpoint)
            .putString(KEY_MODEL, c.model)
            .putString(KEY_API_KEY, c.apiKey)
            .commit()
    }

    fun reset(context: Context) {
        prefs(context).edit().remove(KEY_ENDPOINT).remove(KEY_MODEL).remove(KEY_API_KEY).commit()
    }

    /** Endpoint must be an absolute http(s) URL without credentials or query/fragment. */
    fun validEndpoint(raw: String): Boolean {
        val url = runCatching { java.net.URI(raw.trim()) }.getOrNull() ?: return false
        if (url.scheme?.lowercase() !in setOf("http", "https")) return false
        if (url.host.isNullOrBlank() || url.rawUserInfo != null) return false
        if (url.rawQuery != null || url.rawFragment != null) return false
        return true
    }

    fun valid(config: ModelConfig): Boolean = keyProblem(config) == null

    /**
     * Reduce pasted key text to one key. Single-line fields turn a pasted line
     * break into a space, so a key copied twice ("k k" or "k\nk") arrives as
     * whitespace-separated copies. When every piece is the same key keep one
     * copy; anything else is returned as-is so [keyProblem] can name the issue.
     */
    fun singleKey(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return ""
        val pieces = trimmed.split(Regex("\\s+")).filter { it.isNotEmpty() }
        if (pieces.size > 1 && pieces.distinct().size == 1) return pieces[0]
        return trimmed
    }

    /** Why [config] cannot be used, or null when it is complete and safe. */
    fun keyProblem(config: ModelConfig): String? {
        val c = config.normalized()
        if (!validEndpoint(c.endpoint)) return "接口地址无效"
        if (c.model.isEmpty()) return "请输入模型 ID"
        if (c.model.length > 120) return "模型 ID 过长（最多 120 个字符）"
        if (c.apiKey.isEmpty()) return "请输入 API 密钥"
        if (c.apiKey.length > 512) return "API 密钥过长（最多 512 个字符）"
        if (c.apiKey.any { it == '\n' || it == '\r' || it.isISOControl() }) {
            return "API 密钥不能包含换行或控制字符，请只保留一行"
        }
        if (c.apiKey.any { it.isWhitespace() }) {
            return "API 密钥不能包含空格（可能粘贴了多行内容，只保留一行即可）"
        }
        return null
    }
}
