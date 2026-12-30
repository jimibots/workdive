package com.workdive.overlay

import com.workdive.overlay.model.ModelConfig
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The agent must give up instead of tapping forever: the first repeated tool batch stops
 * the loop, and reaching our own UI ends a "come back to WorkDive" run.
 */
class AgentLoopGuardTest {
    private fun toolCallReply(id: String, name: String, args: String): String =
        """
        {"id":"c1","choices":[{"index":0,"finish_reason":"tool_calls","message":{
          "role":"assistant","content":null,
          "tool_calls":[{"id":"$id","type":"function","function":{"name":"$name","arguments":${
            org.json.JSONObject.quote(args)
        }}}]}}]}
        """.trimIndent()

    private fun stopReply(text: String): String =
        """
        {"id":"c2","choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"$text"}}]}
        """.trimIndent()

    @Test
    fun repeatedIdenticalToolBatchesStopTheLoop() {
        val server = MockWebServer()
        var calls = 0
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                calls++
                // Always answer with the very same tap: a model stuck on one spot.
                return MockResponse().setBody(toolCallReply("call_$calls", "tap", """{"x":10,"y":10}"""))
                    .setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "test-model", "sk-test")
        val agent = com.workdive.overlay.agent.PhoneAgent(
            config = cfg,
            proxyUrl = null,
            screenshot = { null },
            backend = { null },
            geometry = { com.workdive.overlay.capture.ScreenGeometry(100, 200, 50, 100, 0) },
            maxSteps = 6,
        )
        val result = kotlinx.coroutines.runBlocking { agent.run("do the thing") }
        server.shutdown()
        // 1 first action + 2 repeats before the guard trips.
        assertTrue("expected 3 model calls, got $calls", calls == 3)
        assertTrue(result.isNotBlank())
    }

    @Test
    fun returningToOurOwnPackageEndsTheRun() {
        val server = MockWebServer()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest) =
                MockResponse().setBody(toolCallReply("call_1", "press_key", """{"key":"back"}"""))
                    .setHeader("Content-Type", "application/json")
        }
        server.start()
        val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "test-model", "sk-test")
        val agent = com.workdive.overlay.agent.PhoneAgent(
            config = cfg,
            proxyUrl = null,
            screenshot = { null },
            backend = { null },
            geometry = { com.workdive.overlay.capture.ScreenGeometry(100, 200, 50, 100, 0) },
            maxSteps = 6,
            selfPackage = "com.workdive.overlay",
            foreground = { "com.workdive.overlay" },
        )
        val result = kotlinx.coroutines.runBlocking { agent.run("go back to the WorkDive app") }
        server.shutdown()
        assertEquals("已回到 WorkDive，可继续发指令", result)
    }

    @Test
    fun jitteredCoordinatesStillCountAsTheSameAction() {
        val server = MockWebServer()
        var calls = 0
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                calls++
                // Same spot, small coordinate noise: must still be treated as a repeat.
                val x = 230 + calls
                return MockResponse().setBody(toolCallReply("call_$calls", "tap", """{"x":$x,"y":918}"""))
                    .setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "test-model", "sk-test")
        val agent = com.workdive.overlay.agent.PhoneAgent(
            config = cfg,
            proxyUrl = null,
            screenshot = { null },
            backend = { null },
            geometry = { com.workdive.overlay.capture.ScreenGeometry(100, 200, 50, 100, 0) },
            maxSteps = 8,
        )
        kotlinx.coroutines.runBlocking { agent.run("do the thing") }
        server.shutdown()
        assertEquals(3, calls)
    }

    @Test
    fun refusesToTapOurOwnScreenInsteadOfKillingTheSession() {
        val server = MockWebServer()
        var calls = 0
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                calls++
                return if (calls == 1) {
                    MockResponse().setBody(toolCallReply("c1", "tap", """{"x":230,"y":922}"""))
                        .setHeader("Content-Type", "application/json")
                } else {
                    MockResponse().setBody(stopReply("好的"))
                        .setHeader("Content-Type", "application/json")
                }
            }
        }
        server.start()
        val cfg = ModelConfig(server.url("/v1/chat/completions").toString(), "test-model", "sk-test")
        val agent = com.workdive.overlay.agent.PhoneAgent(
            config = cfg,
            proxyUrl = null,
            screenshot = { null },
            backend = { null },
            geometry = { com.workdive.overlay.capture.ScreenGeometry(100, 200, 50, 100, 0) },
            maxSteps = 4,
            selfPackage = "com.workdive.overlay",
            foreground = { "com.workdive.overlay" },
        )
        val result = kotlinx.coroutines.runBlocking { agent.run("do the thing") }
        server.shutdown()
        // The tap was refused, so the loop continued to the next model turn instead of stopping.
        assertEquals("好的", result)
        assertEquals(2, calls)
    }
}
