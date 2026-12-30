package com.workdive.overlay

import com.workdive.overlay.agent.AgentSession
import com.workdive.overlay.agent.PhoneAgent
import com.workdive.overlay.agent.TurnControl
import com.workdive.overlay.capture.ScreenGeometry
import com.workdive.overlay.model.ChatClient
import com.workdive.overlay.model.ModelConfig
import com.workdive.overlay.model.ToolCall
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Streaming chat, mid-stream tool-argument warm-up and the agent's new tool loop. */
class StreamingToolsTest {
    private fun sse(vararg chunks: String): MockResponse =
        MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(chunks.joinToString("\n") { "data: $it" } + "\n\ndata: [DONE]\n\n")

    private fun delta(
        content: String? = null,
        toolCalls: List<Pair<Int, JSONObject>> = emptyList(),
        finish: String? = null,
        usage: JSONObject? = null,
    ): String {
        val choice = JSONObject().put("index", 0)
        finish?.let { choice.put("finish_reason", it) }
        val d = JSONObject()
        content?.let { d.put("content", it) }
        if (toolCalls.isNotEmpty()) {
            d.put("tool_calls", org.json.JSONArray().apply {
                for ((i, tc) in toolCalls) {
                    put(JSONObject().put("index", i).put("id", tc.optString("id"))
                        .put("function", JSONObject().put("name", tc.optString("name")).put("arguments", tc.optString("arguments"))))
                }
            })
        }
        choice.put("delta", d)
        val root = JSONObject().put("choices", org.json.JSONArray().put(choice))
        usage?.let { root.put("usage", it) }
        return root.toString()
    }

    @Test
    fun streamedReplyCarriesTextToolCallsUsageAndOnePreviewPerCall() {
        MockWebServer().use { server ->
            server.enqueue(
                sse(
                    delta(content = "好的，"),
                    delta(content = "我来点。"),
                    delta(toolCalls = listOf(0 to JSONObject().put("id", "c1").put("name", "tap").put("arguments", "{\"x\":1"))),
                    delta(toolCalls = listOf(0 to JSONObject().put("id", "").put("name", "").put("arguments", "0,\"y\":20}"))) ,
                    delta(finish = "tool_calls", usage = JSONObject().put("prompt_tokens", 300).put("completion_tokens", 30)),
                ),
            )
            val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "deepseek-chat", "sk-test")
            val previews = ArrayList<ToolCall>()
            val deltas = ArrayList<String>()
            val reply = ChatClient(cfg).chat(
                messages = listOf(JSONObject().put("role", "user").put("content", "点一下")),
                tools = listOf(JSONObject().put("type", "function")),
                stream = true,
                onDelta = { deltas.add(it) },
                onPreview = { previews.add(it) },
            )
            assertEquals("好的，我来点。", reply.content)
            assertEquals(1, reply.toolCalls.size)
            assertEquals("tap", reply.toolCalls[0].name)
            assertEquals("{\"x\":10,\"y\":20}", reply.toolCalls[0].arguments)
            assertTrue(reply.streamed)
            assertEquals(300L, reply.usage?.inputTokens)
            assertEquals(30L, reply.usage?.outputTokens)
            assertEquals(listOf("好的，", "我来点。"), deltas)
            // The preview fires exactly once, when the arguments first form a complete object.
            assertEquals(1, previews.size)
            assertEquals("{\"x\":10,\"y\":20}", previews[0].arguments)
            val body = JSONObject(server.takeRequest().body.readUtf8())
            assertTrue(body.getBoolean("stream"))
            assertTrue(body.getJSONObject("stream_options").getBoolean("include_usage"))
        }
    }

    @Test
    fun endpointIgnoringStreamFallsBackToPlainJson() {
        MockWebServer().use { server ->
            server.enqueue(
                MockResponse().setHeader("Content-Type", "application/json").setBody(
                    JSONObject().put("choices", org.json.JSONArray().put(
                        JSONObject().put("index", 0).put("finish_reason", "stop")
                            .put("message", JSONObject().put("role", "assistant").put("content", "纯 JSON 回复")),
                    )).toString(),
                ),
            )
            val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "deepseek-chat", "sk-test")
            val reply = ChatClient(cfg).chat(
                messages = listOf(JSONObject().put("role", "user").put("content", "hi")),
                stream = true,
            )
            assertEquals("纯 JSON 回复", reply.content)
            assertFalse(reply.streamed)
        }
    }

    @Test
    fun toolDeclarationsIncludeTheDesktopParityTools() {
        val names = PhoneAgent.tools.map { it.getJSONObject("function").getString("name") }
        assertTrue(names.containsAll(listOf("tap", "wait", "task", "look_back")))
        val task = PhoneAgent.tools.first { it.getJSONObject("function").getString("name") == "task" }
        val props = task.getJSONObject("function").getJSONObject("parameters").getJSONObject("properties")
        assertTrue(props.has("name") && props.has("lasting"))
    }

    @Test
    fun taskAndWaitToolsRunWithoutAccessibilityAndStopWhenTheModelFinishes() {
        val tasks = ArrayList<String>()
        val server = MockWebServer()
        var calls = 0
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                calls++
                return when (calls) {
                    1 -> sse(
                        delta(toolCalls = listOf(
                            0 to JSONObject().put("id", "t1").put("name", "task")
                                .put("arguments", JSONObject().put("name", "整理下载目录").put("lasting", true).toString()),
                        )),
                        delta(finish = "tool_calls"),
                    )
                    2 -> sse(
                        delta(toolCalls = listOf(
                            0 to JSONObject().put("id", "w1").put("name", "wait")
                                .put("arguments", "{\"for\":\"screen\",\"max_ms\":0}"),
                        )),
                        delta(finish = "tool_calls"),
                    )
                    else -> sse(delta(content = "任务已命名"), delta(finish = "stop"))
                }
            }
        }
        server.start()
        val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "deepseek-chat", "sk-test")
        TurnControl.reset()
        AgentSession.idle("deepseek-chat")
        val agent = PhoneAgent(
            config = cfg,
            proxyUrl = null,
            screenshot = { null },
            backend = { null },
            geometry = { ScreenGeometry(100, 200, 50, 100, 0) },
            maxSteps = 4,
            onStep = { _, _ -> tasks.add(AgentSession.state.value.task) },
        )
        val result = kotlinx.coroutines.runBlocking { agent.run("整理下载目录") }
        server.shutdown()
        assertEquals("任务已命名", result)
        assertEquals(3, calls)
        // The task tool was executed even with no accessibility backend.
        val snap = AgentSession.state.value
        assertEquals("整理下载目录", snap.task)
        assertTrue(snap.taskLasting)
        // A lasting task survives the turn finishing.
        assertEquals("整理下载目录", AgentSession.state.value.task)
    }

    @Test
    fun lookBackWithoutHistoryReportsNoHistoryToTheModel() {
        val server = MockWebServer()
        var calls = 0
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                calls++
                return if (calls == 1) {
                    sse(
                        delta(toolCalls = listOf(
                            0 to JSONObject().put("id", "l1").put("name", "look_back")
                                .put("arguments", "{\"seconds_ago\":5}"),
                        )),
                        delta(finish = "tool_calls"),
                    )
                } else {
                    sse(delta(content = "没有旧画面"), delta(finish = "stop"))
                }
            }
        }
        server.start()
        val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "deepseek-chat", "sk-test")
        TurnControl.reset()
        AgentSession.idle("deepseek-chat")
        val agent = PhoneAgent(
            config = cfg, proxyUrl = null, screenshot = { null }, backend = { null },
            geometry = { ScreenGeometry(100, 200, 50, 100, 0) }, maxSteps = 3,
        )
        val result = kotlinx.coroutines.runBlocking { agent.run("刚才屏幕上是什么") }
        server.shutdown()
        assertEquals("没有旧画面", result)
        assertEquals(2, calls)
    }
}
