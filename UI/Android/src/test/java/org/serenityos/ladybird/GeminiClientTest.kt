/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class GeminiClientTest {
    @Test
    fun prefersFlashModelsThatSummarizeText() {
        val ids = listOf(
            "gemini-2.5-pro", "gemini-2.5-flash", "gemini-2.5-flash-lite", "gemini-flash-latest", "gemini-flash-lite-latest",
            "gemini-3-flash-preview", "gemini-2.5-flash-image", "gemini-2.5-flash-preview-tts", "gemini-embedding-001",
            "gemma-3-27b-it", "gemini-2.0-flash-001", "gemini-2.0-flash", "gemini-2.5-flash-native-audio-latest"
        )
        assertEquals(
            listOf(
                "gemini-flash-latest", "gemini-3-flash-preview", "gemini-2.5-flash", "gemini-2.0-flash", "gemini-2.0-flash-001",
                "gemini-flash-lite-latest", "gemini-2.5-flash-lite"
            ),
            GeminiClient.rank(ids.map { GeminiClient.Model(it, 0) }).map { it.id }
        )
    }

    @Test
    fun tellsAWrongKeyFromLimitsAndOutages() {
        val key = GeminiClient.failure(400, """{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.",
            "status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID"}]}}""")
        assertEquals(GeminiClient.Problem.Key, key.problem)
        assertEquals("API key not valid. Please pass a valid API key.", key.message)

        fun quota(id: String, delay: String) = """{"error":{"code":429,"message":"You exceeded your current quota.","status":"RESOURCE_EXHAUSTED",
            "details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaMetric":"generate_content_free_tier_requests",
            "quotaId":"$id","quotaValue":"20"}]},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"$delay"}]}}"""
        assertEquals(GeminiClient.Problem.DailyLimit, GeminiClient.failure(429, quota("GenerateRequestsPerDayPerProjectPerModel-FreeTier", "33s")).problem)
        val minute = GeminiClient.failure(429, quota("GenerateRequestsPerMinutePerProjectPerModel-FreeTier", "7.5s"))
        assertEquals(GeminiClient.Problem.RateLimited, minute.problem)
        assertEquals(7500L, minute.retryAfterMillis)
        val paidOnly = GeminiClient.failure(429, """{"error":{"code":429,"message":"Quota exceeded for metric: x, limit: 0, model: gemini-pro"}}""")
        assertEquals(GeminiClient.Problem.DailyLimit, paidOnly.problem)

        assertEquals(GeminiClient.Problem.Unavailable, GeminiClient.failure(503, """{"error":{"message":"The model is overloaded."}}""").problem)
        val gateway = GeminiClient.failure(502, "<html>Bad gateway</html>")
        assertEquals(GeminiClient.Problem.Unavailable, gateway.problem)
        assertEquals("HTTP 502", gateway.message)
        assertEquals(GeminiClient.Problem.Other, GeminiClient.failure(400, """{"error":{"message":"User location is not supported."}}""").problem)
    }

    @Test
    fun sendsTheKeyInAHeaderAndReadsAllPagesOfModels() {
        FakeServer { request ->
            when (request.path) {
                "/models?pageSize=1000" -> 200 to """{"models":[{"name":"models/gemini-2.5-flash-lite","inputTokenLimit":1048576,
                    "supportedGenerationMethods":["generateContent","countTokens"]}],"nextPageToken":"two"}"""
                "/models?pageSize=1000&pageToken=two" -> 200 to """{"models":[{"name":"models/gemini-2.5-flash","inputTokenLimit":200000,
                    "supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-2.5-flash-embedding","supportedGenerationMethods":["embedContent"]}]}"""
                "/models/gemini-2.5-flash:streamGenerateContent?alt=sse" -> 200 to listOf(
                    """{"candidates":[{"content":{"role":"model","parts":[{"text":"Considering the methods","thought":true},{"text":"{\"tldr\":"}]}}]}""",
                    """{"candidates":[{"content":{"parts":[{"text":"\"x\"}"}]},"finishReason":"STOP"}]}""",
                    """{"usageMetadata":{"totalTokenCount":9}}""",
                ).joinToString("") { "data: $it\r\n\r\n" }
                else -> 404 to ""
            }
        }.use { server ->
            val client = GeminiClient("secret", server.url)
            val models = client.models()
            assertEquals(listOf("gemini-2.5-flash", "gemini-2.5-flash-lite"), models.map { it.id })
            assertEquals(200000, models.first().inputTokens)
            val progress = mutableListOf<String>()
            val reply = client.generate("gemini-2.5-flash", JSONObject().put("contents", "x")) { progress.add(it) }
            assertEquals(listOf("{\"tldr\":", "{\"tldr\":\"x\"}"), progress)
            assertEquals("{\"tldr\":\"x\"}", reply.text)
            assertEquals("STOP", reply.finishReason)
            assertEquals(listOf("secret"), server.requests.map { it.key }.distinct())
            assertEquals("""{"contents":"x"}""", server.requests.last().body)
            // Asking again for a model that isn't there wouldn't help.
            assertEquals(GeminiClient.Problem.Other,
                assertThrows(GeminiClient.Failure::class.java) { client.generate("gemini-0", JSONObject()) }.problem)
        }
    }

    @Test
    fun reportsBlockedPromptsAndUnreachableServers() {
        FakeServer { 200 to "data: {\"error\":{\"code\":503,\"message\":\"Overloaded\"}}\n\n" }.use { server ->
            val failure = assertThrows(GeminiClient.Failure::class.java) { GeminiClient("k", server.url).generate("m", JSONObject()) }
            assertEquals(GeminiClient.Problem.Unavailable, failure.problem)
        }
        FakeServer { 200 to """data: {"promptFeedback":{"blockReason":"PROHIBITED_CONTENT"}}""" }.use { server ->
            val failure = assertThrows(GeminiClient.Failure::class.java) { GeminiClient("k", server.url).generate("m", JSONObject()) }
            assertEquals(GeminiClient.Problem.Declined, failure.problem)
        }
        val closed = FakeServer { 200 to "" }.let { it.close(); it.url }
        val failure = assertThrows(GeminiClient.Failure::class.java) { GeminiClient("k", closed).models() }
        assertEquals(GeminiClient.Problem.Network, failure.problem)
        assertThrows(IllegalArgumentException::class.java) { GeminiClient("k", "http://example.com/") }
    }
}
