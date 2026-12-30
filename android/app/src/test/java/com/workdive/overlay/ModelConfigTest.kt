package com.workdive.overlay

import com.workdive.overlay.model.ChatClient
import com.workdive.overlay.model.ModelConfig
import com.workdive.overlay.model.ModelConfigStore
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ModelConfigTest {
    @Test
    fun defaultModelIsDeepSeekOfficialWithAnEmptyKey() {
        val d = ModelConfigStore.defaults()
        assertEquals("https://api.deepseek.com/chat/completions", d.endpoint)
        assertEquals("deepseek-chat", d.model)
        assertEquals("", d.apiKey)
        assertFalse(d.isComplete)
        assertFalse(ModelConfigStore.valid(d))
    }

    @Test
    fun endpointAndFieldValidationRejectsUnsafeInput() {
        val ok = ModelConfig("https://api.deepseek.com/chat/completions", "deepseek-chat", "k".repeat(20))
        assertTrue(ModelConfigStore.valid(ok))
        assertFalse(ModelConfigStore.validEndpoint("ftp://api.example.com/v1"))
        assertFalse(ModelConfigStore.validEndpoint("api.example.com/v1"))
        assertFalse(ModelConfigStore.validEndpoint("https://user:pass@api.example.com/v1"))
        assertFalse(ModelConfigStore.validEndpoint("https://api.example.com/v1?x=1"))
        assertFalse(ModelConfigStore.validEndpoint(""))
        assertFalse(ModelConfigStore.valid(ok.copy(model = " ")))
        assertFalse(ModelConfigStore.valid(ok.copy(apiKey = "")))
        assertFalse(ModelConfigStore.valid(ok.copy(apiKey = "has space")))
        assertFalse(ModelConfigStore.valid(ok.copy(apiKey = "x".repeat(513))))
        assertTrue(ModelConfigStore.valid(ok.copy(endpoint = " http://127.0.0.1:8000/v1/chat/completions ")))
    }

    @Test
    fun pastedKeyTwiceBecomesOneKeyAndWhitespaceGetsARealReason() {
        val key = "sk-" + "a1B2c3D4e5".repeat(7) + "-Z"
        // A pasted line break collapses to a space in a single-line field; the
        // same key pasted twice (the reported case) must reduce to one copy.
        assertEquals(key, ModelConfigStore.singleKey("$key $key"))
        assertEquals(key, ModelConfigStore.singleKey("$key\n$key"))
        assertEquals(key, ModelConfigStore.singleKey("  $key\n"))
        assertEquals("", ModelConfigStore.singleKey(" \n "))
        val cfg = ModelConfig("https://api.sophnet.com/v1/chat/completions", "DeepSeek-V4.1-Flash-1214", key)
        assertTrue(ModelConfigStore.valid(cfg))
        assertEquals(null, ModelConfigStore.keyProblem(cfg))
        // Mixed content is not silently collapsed and names the real cause.
        assertEquals(
            "API 密钥不能包含空格（可能粘贴了多行内容，只保留一行即可）",
            ModelConfigStore.keyProblem(cfg.copy(apiKey = "$key other")),
        )
        assertEquals(
            "API 密钥不能包含换行或控制字符，请只保留一行",
            ModelConfigStore.keyProblem(cfg.copy(apiKey = "$key\n$key")),
        )
        assertEquals(
            "API 密钥过长（最多 512 个字符）",
            ModelConfigStore.keyProblem(cfg.copy(apiKey = "k".repeat(513))),
        )
    }

    @Test
    fun chatClientPostsOpenAiRequestAndParsesToolCalls() {
        MockWebServer().use { server ->
            server.enqueue(
                MockResponse().setResponseCode(200).setHeader("Content-Type", "application/json").setBody(
                    JSONObject().put(
                        "choices", org.json.JSONArray().put(
                            JSONObject()
                                .put("index", 0)
                                .put("finish_reason", "tool_calls")
                                .put("message", JSONObject()
                                    .put("role", "assistant")
                                    .put("content", "")
                                    .put("tool_calls", org.json.JSONArray().put(
                                        JSONObject()
                                            .put("id", "call_1")
                                            .put("type", "function")
                                            .put("function", JSONObject()
                                                .put("name", "tap")
                                                .put("arguments", "{\"x\":10,\"y\":20}")),
                                    ))),
                        ),
                    ).toString(),
                ),
            )
            val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "test-model", "sk-test-key")
            val reply = ChatClient(cfg).chat(
                messages = listOf(JSONObject().put("role", "user").put("content", "hi")),
                tools = listOf(JSONObject().put("type", "function")),
            )
            assertEquals(1, reply.toolCalls.size)
            assertEquals("tap", reply.toolCalls[0].name)
            assertEquals("{\"x\":10,\"y\":20}", reply.toolCalls[0].arguments)
            val req = server.takeRequest()
            assertEquals("POST", req.method)
            assertEquals("/v1/chat/completions", req.path)
            assertEquals("Bearer sk-test-key", req.getHeader("Authorization"))
            val body = JSONObject(req.body.readUtf8())
            assertEquals("test-model", body.getString("model"))
            assertFalse(body.getBoolean("stream"))
            assertTrue(body.has("tools"))
        }
    }

    @Test
    fun chatClientSurfacesHttpErrors() {
        MockWebServer().use { server ->
            server.enqueue(MockResponse().setResponseCode(401).setBody("{\"error\":\"bad key\"}"))
            val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "m", "k")
            val err = runCatching { ChatClient(cfg).chat(listOf(JSONObject().put("role", "user").put("content", "hi"))) }.exceptionOrNull()
            assertTrue(err is com.workdive.overlay.model.ModelHttpException)
            assertEquals(401, (err as com.workdive.overlay.model.ModelHttpException).status)
        }
    }
}
