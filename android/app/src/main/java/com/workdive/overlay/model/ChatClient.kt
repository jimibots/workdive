package com.workdive.overlay.model

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.TimeUnit

data class ToolCall(val id: String, val name: String, val arguments: String)

data class ChatReply(
    val content: String,
    val toolCalls: List<ToolCall>,
    val finishReason: String?,
    /** Token counts reported by the endpoint, when present. */
    val usage: TokenUsage? = null,
    /** True when the reply arrived over server-sent events. */
    val streamed: Boolean = false,
)

class ModelHttpException(val status: Int, val body: String) : IOException("HTTP $status: ${body.take(200)}")

/** Plain OpenAI-compatible Chat Completions client (DeepSeek official, any /chat/completions endpoint). */
class ChatClient(
    private val config: ModelConfig,
    private val proxyUrl: String? = null,
    private val http: OkHttpClient = defaultHttp(proxyUrl),
) {
    private val url: String get() = config.endpoint.trim()

    /**
     * One chat turn. With [stream] true the request asks for server-sent events and
     * `stream_options.include_usage`; a gateway that answers with plain JSON is still
     * accepted. [onDelta] receives incremental assistant text; [onPreview] fires once
     * per tool call as soon as its arguments become a complete JSON object, mid-stream
     * only. A preview is advisory: the returned [ChatReply] is still the accepted batch
     * and is parsed in full again.
     */
    fun chat(
        messages: List<JSONObject>,
        tools: List<JSONObject> = emptyList(),
        toolChoice: String = "auto",
        temperature: Double = 0.2,
        maxTokens: Int = 1024,
        stream: Boolean = false,
        onDelta: ((String) -> Unit)? = null,
        onPreview: ((ToolCall) -> Unit)? = null,
    ): ChatReply {
        if (!stream) return request(messages, tools, toolChoice, temperature, maxTokens)
        return try {
            streamReply(messages, tools, toolChoice, temperature, maxTokens, onDelta, onPreview)
                ?: request(messages, tools, toolChoice, temperature, maxTokens)
        } catch (e: ModelHttpException) {
            // HTTP errors are real answers from the endpoint; do not retry blindly.
            throw e
        } catch (_: IOException) {
            // Nothing usable was delivered: retry without streaming so the turn still works.
            request(messages, tools, toolChoice, temperature, maxTokens)
        }
    }

    private fun buildRequest(
        messages: List<JSONObject>,
        tools: List<JSONObject>,
        toolChoice: String,
        temperature: Double,
        maxTokens: Int,
        streaming: Boolean,
    ): Request {
        val body = JSONObject()
            .put("model", config.model.trim())
            .put("messages", JSONArray(messages))
            .put("temperature", temperature)
            .put("max_tokens", maxTokens)
            .put("stream", streaming)
        if (streaming) body.put("stream_options", JSONObject().put("include_usage", true))
        if (tools.isNotEmpty()) {
            body.put("tools", JSONArray(tools))
            body.put("tool_choice", toolChoice)
        }
        return Request.Builder()
            .url(url)
            .header("Authorization", "Bearer ${config.apiKey.trim()}")
            .header("Content-Type", "application/json")
            // Gateways fronted by OpenAI-style WAFs block the default okhttp UA.
            .header("User-Agent", USER_AGENT)
            .post(body.toString().toRequestBody(JSON))
            .build()
    }

    private fun request(
        messages: List<JSONObject>,
        tools: List<JSONObject>,
        toolChoice: String,
        temperature: Double,
        maxTokens: Int,
    ): ChatReply {
        val req = buildRequest(messages, tools, toolChoice, temperature, maxTokens, streaming = false)
        http.newCall(req).execute().use { resp ->
            val text = resp.body?.string().orEmpty()
            if (!resp.isSuccessful) throw ModelHttpException(resp.code, text)
            val json = runCatching { JSONObject(text) }
                .getOrElse { throw ModelHttpException(resp.code, "invalid json: ${text.take(120)}") }
            return parseReply(json, streamed = false)
        }
    }

    /**
     * Streams one reply. Returns null when the endpoint ignored `stream` and answered
     * with a single JSON document instead; throws IOException when the stream failed
     * before anything was delivered so [chat] can retry non-streaming.
     */
    private fun streamReply(
        messages: List<JSONObject>,
        tools: List<JSONObject>,
        toolChoice: String,
        temperature: Double,
        maxTokens: Int,
        onDelta: ((String) -> Unit)?,
        onPreview: ((ToolCall) -> Unit)?,
    ): ChatReply? {
        val req = buildRequest(messages, tools, toolChoice, temperature, maxTokens, streaming = true)
        http.newCall(req).execute().use { resp ->
            if (!resp.isSuccessful) {
                val text = resp.body?.string().orEmpty()
                throw ModelHttpException(resp.code, text)
            }
            val type = resp.header("Content-Type").orEmpty()
            if (!type.contains("text/event-stream", ignoreCase = true)) {
                val text = resp.body?.string().orEmpty()
                val json = runCatching { JSONObject(text) }
                    .getOrElse { throw ModelHttpException(resp.code, "invalid json: ${text.take(120)}") }
                return parseReply(json, streamed = false)
            }
            val content = StringBuilder()
            val calls = sortedMapOf<Int, CallBuilder>()
            var finish: String? = null
            var usage: TokenUsage? = null
            var delivered = false
            val source = resp.body?.source() ?: throw IOException("empty stream body")
            source.use {
                while (true) {
                    val line = it.readUtf8Line() ?: break
                    if (!line.startsWith("data:")) continue
                    val data = line.removePrefix("data:").trim()
                    if (data.isEmpty()) continue
                    if (data == "[DONE]") break
                    val chunk = runCatching { JSONObject(data) }.getOrNull() ?: continue
                    chunk.optJSONObject("usage")?.let { u -> usage = parseUsage(u) }
                    val choices = chunk.optJSONArray("choices") ?: continue
                    val choice = choices.optJSONObject(0) ?: continue
                    (choice.opt("finish_reason") as? String)?.let { finish = it }
                    val delta = choice.optJSONObject("delta") ?: continue
                    (delta.opt("content") as? String)?.takeIf { it.isNotEmpty() }?.let { text ->
                        content.append(text)
                        delivered = true
                        onDelta?.invoke(text)
                    }
                    val tcs = delta.optJSONArray("tool_calls") ?: continue
                    for (i in 0 until tcs.length()) {
                        val tc = tcs.optJSONObject(i) ?: continue
                        val index = tc.optInt("index", i)
                        val b = calls.getOrPut(index) { CallBuilder(index) }
                        (tc.opt("id") as? String)?.takeIf { it.isNotBlank() }?.let { b.id = it }
                        val fn = tc.optJSONObject("function") ?: continue
                        (fn.opt("name") as? String)?.takeIf { it.isNotBlank() }?.let { b.name = it }
                        (fn.opt("arguments") as? String)?.let { b.args.append(it) }
                        delivered = true
                        if (onPreview != null && !b.previewed && b.id.isNotBlank() && b.name.isNotBlank()) {
                            val args = b.args.toString()
                            if (isCompleteObject(args)) {
                                b.previewed = true
                                onPreview(ToolCall(b.id, b.name, args))
                            }
                        }
                    }
                }
            }
            val toolCalls = calls.values.map {
                ToolCall(it.id.ifBlank { "call_${it.index}" }, it.name, it.args.toString().ifBlank { "{}" })
            }
            return ChatReply(content.toString(), toolCalls, finish, usage, streamed = true)
        }
    }

    private class CallBuilder(val index: Int) {
        var id: String = ""
        var name: String = ""
        val args = StringBuilder()
        var previewed: Boolean = false
    }

    private fun isCompleteObject(text: String): Boolean {
        if (text.isBlank() || !text.trimStart().startsWith("{")) return false
        return runCatching { JSONObject(text) }.isSuccess
    }

    private fun parseReply(json: JSONObject, streamed: Boolean): ChatReply {
        val choice = json.optJSONArray("choices")?.optJSONObject(0)
            ?: throw ModelHttpException(0, "no choices")
        val message = choice.optJSONObject("message") ?: JSONObject()
        val calls = ArrayList<ToolCall>()
        val tc = message.optJSONArray("tool_calls")
        if (tc != null) {
            for (i in 0 until tc.length()) {
                val c = tc.optJSONObject(i) ?: continue
                val fn = c.optJSONObject("function") ?: continue
                calls.add(
                    ToolCall(
                        id = c.optString("id", "call_$i"),
                        name = fn.optString("name"),
                        arguments = fn.optString("arguments", "{}"),
                    ),
                )
            }
        }
        return ChatReply(
            content = message.optString("content", ""),
            toolCalls = calls,
            finishReason = choice.optString("finish_reason").ifEmpty { null },
            usage = json.optJSONObject("usage")?.let { parseUsage(it) },
            streamed = streamed,
        )
    }

    private fun parseUsage(u: JSONObject): TokenUsage {
        val input = u.optLong("prompt_tokens", u.optLong("input_tokens", 0L))
        val output = u.optLong("completion_tokens", u.optLong("output_tokens", 0L))
        val cached = u.optJSONObject("prompt_tokens_details")?.optLong("cached_tokens", 0L)
            ?: u.optLong("prompt_cache_hit_tokens", 0L)
        return TokenUsage(input, cached.coerceIn(0L, input), output)
    }

    companion object {
        private val JSON = "application/json; charset=utf-8".toMediaType()
        const val USER_AGENT = "workdive/0.7.14-android"

        fun defaultHttp(proxyUrl: String?): OkHttpClient {
            val builder = OkHttpClient.Builder()
                .connectTimeout(20, TimeUnit.SECONDS)
                .readTimeout(120, TimeUnit.SECONDS)
                .writeTimeout(30, TimeUnit.SECONDS)
            val proxy = parseProxy(proxyUrl)
            if (proxy != null) builder.proxy(proxy)
            return builder.build()
        }

        private fun parseProxy(proxyUrl: String?): java.net.Proxy? {
            val raw = proxyUrl?.trim().orEmpty()
            if (raw.isEmpty()) return null
            return runCatching {
                val uri = java.net.URI(if (raw.contains("://")) raw else "http://$raw")
                val host = uri.host ?: return null
                val port = if (uri.port > 0) uri.port else 7890
                java.net.Proxy(java.net.Proxy.Type.HTTP, java.net.InetSocketAddress(host, port))
            }.getOrNull()
        }
    }
}

/** One short hello against a candidate configuration; returns cost-free reachability + model echo. */
fun testModelConfig(config: ModelConfig, proxyUrl: String? = null): Result<String> = runCatching {
    val reply = ChatClient(config, proxyUrl).chat(
        messages = listOf(
            JSONObject().put("role", "user").put("content", "回复 OK"),
        ),
        maxTokens = 8,
        temperature = 0.0,
    )
    reply.content.trim().ifEmpty { "OK" }.take(80)
}
