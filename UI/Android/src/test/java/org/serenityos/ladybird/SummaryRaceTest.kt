/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.time.Instant
import java.util.Collections
import kotlin.concurrent.thread
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class SummaryRaceTest {
    private val overloaded = 503 to """{"error":{"code":503,"status":"UNAVAILABLE","message":"The model is overloaded."}}"""
    private val spent = 429 to """{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded","details":[
        {"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]}]}}"""

    private fun part(text: String, finish: String? = null) = "data: " + JSONObject().put("candidates", listOf(
        JSONObject().put("content", JSONObject().put("parts", listOf(JSONObject().put("text", text)))).put("finishReason", finish))) + "\r\n\r\n"

    private fun answer(text: String) = 200 to part(text, "STOP")

    private fun models(vararg ids: String) = ids.map { GeminiClient.Model(it, 1000) }

    private val FakeServer.Request.model get() = path.substringAfter("/models/").substringBefore(':')

    private val patient = SummaryRace.Timing(gaps = listOf(20_000), patience = 20_000, pause = 20_000, rests = emptyList())

    private class Heard : SummaryRace.Listener {
        val asked: MutableList<List<String>> = Collections.synchronizedList(mutableListOf())
        val texts: MutableList<Pair<String, String>> = Collections.synchronizedList(mutableListOf())

        override fun onAsked(models: List<String>) {
            asked.add(models)
        }

        override fun onText(model: GeminiClient.Model, text: String) {
            texts.add(model.id to text)
        }
    }

    private fun SummaryRace.run(heard: Heard = Heard()) = run({ model, settings ->
        JSONObject().put("model", model.id).put("thinking", settings.thinking).put("brief", settings.briefQuotes)
    }, heard)

    // Without a list to fetch, unless the test is about that.
    private fun memory(vararg ids: String) = SummaryRace.Memory(models(*ids), System.currentTimeMillis())

    private fun <T> within(millis: Long, action: () -> T): T {
        val start = System.nanoTime()
        return action().also { assertTrue("Took ${(System.nanoTime() - start) / 1_000_000} ms", (System.nanoTime() - start) / 1_000_000 < millis) }
    }

    @Test
    fun goesWithTheFirstModelThatWritesAndBeginsWithItNextTime() {
        FakeServer { request ->
            when (request.model) {
                "a-lite" -> 200 to FakeServer.pause(4000) + part("Late", "STOP")
                else -> answer("By ${request.model}")
            }
        }.use { server ->
            val memory = memory("a-lite", "b-lite", "c")
            val heard = Heard()
            val timing = SummaryRace.Timing(gaps = listOf(150))
            val answer = within(2000) { SummaryRace(GeminiClient("k", server.url), memory, timing).run(heard) }
            assertEquals("b-lite", answer.model.id)
            assertEquals("By b-lite", answer.text)
            assertEquals(listOf(listOf("a-lite"), listOf("a-lite", "b-lite")), heard.asked)
            assertEquals(listOf("b-lite" to "By b-lite"), heard.texts)
            assertEquals("b-lite", memory.preferred)
            assertEquals(listOf("a-lite", "b-lite"), server.requests.map { it.model })

            within(1000) { SummaryRace(GeminiClient("k", server.url), memory, patient).run() }
            assertEquals(listOf("a-lite", "b-lite", "b-lite"), server.requests.map { it.model })
        }
    }

    @Test
    fun asksTheNextModelAtOnceWhenOneFails() {
        FakeServer { request ->
            when (request.model) {
                "a" -> overloaded
                "b" -> spent
                "c" -> 404 to """{"error":{"code":404,"message":"models/c is not found"}}"""
                else -> answer("Done")
            }
        }.use { server ->
            val now = Instant.parse("2026-12-22T07:30:00Z").toEpochMilli()
            val memory = SummaryRace.Memory(models("a", "b", "c", "d"), now)
            val answer = within(3000) { SummaryRace(GeminiClient("k", server.url), memory, patient) { now }.run() }
            assertEquals("d", answer.model.id)
            // The free requests per day start again at midnight in California, 08:00 UTC in winter.
            assertEquals(mapOf("b" to Instant.parse("2026-12-22T08:00:00Z").toEpochMilli()), memory.spentUntil)
            assertEquals(setOf("a"), memory.busyUntil.keys)
            assertEquals(listOf("a", "b", "d"), memory.models.map { it.id })
            assertEquals(0, memory.modelsAt)

            // A model that was just busy goes last, and one without free use left isn't asked.
            memory.modelsAt = now
            memory.preferred = null
            val asked = server.requests.size
            FakeServer { request -> if (request.model == "d") overloaded else answer("Done") }.use { other ->
                assertEquals("a", SummaryRace(GeminiClient("k", other.url), memory, patient) { now }.run().model.id)
                assertEquals(listOf("d", "a"), other.requests.map { it.model })
            }
            assertEquals(asked, server.requests.size)
        }
    }

    @Test
    fun leavesAModelThatStopsInTheMiddle() {
        FakeServer { request ->
            if (request.model == "a") 200 to part("Half of ") + FakeServer.pause(4000) + part("it", "STOP") else answer("All of it")
        }.use { server ->
            val heard = Heard()
            val timing = SummaryRace.Timing(gaps = listOf(20_000), pause = 250)
            val answer = within(2000) { SummaryRace(GeminiClient("k", server.url), memory("a", "b"), timing).run(heard) }
            assertEquals("All of it", answer.text)
            assertEquals(listOf("a" to "Half of ", "b" to "All of it"), heard.texts)
        }
        // It lets go of the ones that are too late, too, and goes back to them if the first one stops.
        FakeServer { request ->
            when {
                // The server only notices at the second part that nobody reads the first.
                request.model == "a" -> 200 to FakeServer.pause(300) + part("A") + FakeServer.pause(50) + part("", "STOP")
                else -> 200 to part("B") + FakeServer.pause(4000) + part("C", "STOP")
            }
        }.use { server ->
            val timing = SummaryRace.Timing(gaps = listOf(50), pause = 200)
            assertEquals("A", within(2500) { SummaryRace(GeminiClient("k", server.url), memory("a", "b"), timing).run() }.text)
            assertEquals(listOf("a", "b", "a"), server.requests.map { it.model })
            assertFalse(server.requests[0].answered)
        }
    }

    @Test
    fun triesOtherSettingsWhereAModelRefusesThem() {
        FakeServer { request ->
            val body = JSONObject(request.body)
            when {
                body.has("thinking") -> 400 to """{"error":{"code":400,"message":"Thinking level is not supported."}}"""
                !body.getBoolean("brief") -> 200 to part("", "RECITATION")
                else -> answer("Done")
            }
        }.use { server ->
            assertEquals("Done", SummaryRace(GeminiClient("k", server.url), memory("gemini-3.5-flash"), patient).run().text)
            assertEquals(
                listOf("""{"thinkingLevel":"minimal"} false""", """{"thinkingLevel":"low"} false""", "null false", "null true"),
                server.requests.map { JSONObject(it.body) }.map { "${it.opt("thinking")} ${it.get("brief")}" }
            )
        }
        assertEquals("[null]", SummaryRace.thinking("gemini-3.5-flash-lite").toString())
        assertEquals("""[{"thinkingLevel":"low"}, null]""", SummaryRace.thinking("gemini-4-hydrogen").toString())
        assertEquals("""[{"thinkingLevel":"low"}, null]""", SummaryRace.thinking("gemini-3.8-flash").toString())
        assertEquals("""[{"thinkingBudget":0}, null]""", SummaryRace.thinking("gemini-2.5-flash").toString())
    }

    @Test
    fun asksBusyModelsAgainAfterARestAndThenSaysWhatEachDid() {
        var requests = 0
        FakeServer { if (++requests <= 3) overloaded else answer("Done") }.use { server ->
            val timing = SummaryRace.Timing(gaps = listOf(20_000), rests = listOf(100, 100))
            assertEquals("Done", within(2000) { SummaryRace(GeminiClient("k", server.url), memory("a", "b"), timing).run() }.text)
            assertEquals(listOf("a", "b", "a", "b"), server.requests.map { it.model })
        }
        FakeServer { overloaded }.use { server ->
            val timing = SummaryRace.Timing(gaps = listOf(20_000), rests = listOf(100, 100))
            val lost = assertThrows(SummaryRace.Lost::class.java) {
                within(2500) { SummaryRace(GeminiClient("k", server.url), memory("a", "b"), timing).run() }
            }
            assertEquals(GeminiClient.Problem.Unavailable, lost.problem)
            assertEquals(listOf("a The model is overloaded.", "b The model is overloaded."), lost.tried.map { "${it.model} ${it.message}" })
            assertEquals(6, server.requests.size)
        }
    }

    @Test
    fun givesUpWhenNoModelWritesInTime() {
        FakeServer { request -> if (request.model == "a") overloaded else 200 to FakeServer.pause(4000) }.use { server ->
            val timing = SummaryRace.Timing(gaps = listOf(50), patience = 600)
            val lost = assertThrows(SummaryRace.Lost::class.java) {
                within(2000) { SummaryRace(GeminiClient("k", server.url), memory("a", "b", "c", "d", "e", "f"), timing).run() }
            }
            assertEquals(GeminiClient.Problem.Unavailable, lost.problem)
            // It waits for four at once at most.
            assertEquals(listOf("a", "b", "c", "d", "e"), lost.tried.map { it.model })
            assertEquals("No answer", lost.tried.last().message)
        }
    }

    @Test
    fun saysAtOnceWhatNoOtherModelCouldHelpWith() {
        FakeServer { 400 to """{"error":{"message":"API key not valid.","details":[{"reason":"API_KEY_INVALID"}]}}""" }.use { server ->
            val lost = assertThrows(SummaryRace.Lost::class.java) { SummaryRace(GeminiClient("bad", server.url), memory("a", "b"), patient).run() }
            assertEquals(GeminiClient.Problem.Key, lost.problem)
            assertEquals(1, server.requests.size)
        }
        val closed = FakeServer { overloaded }.let { it.close(); it.url }
        val offline = assertThrows(SummaryRace.Lost::class.java) {
            within(2000) { SummaryRace(GeminiClient("k", closed), memory("a", "b", "c"), patient).run() }
        }
        assertEquals(GeminiClient.Problem.Network, offline.problem)
        assertEquals(2, offline.tried.size)

        FakeServer { spent }.use { server ->
            val memory = memory("a", "b")
            val race = { SummaryRace(GeminiClient("k", server.url), memory, patient).run() }
            assertEquals(GeminiClient.Problem.DailyLimit, assertThrows(SummaryRace.Lost::class.java) { race() }.problem)
            assertEquals(2, server.requests.size)
            // Tried again on the same day, it doesn't ask them.
            assertEquals(GeminiClient.Problem.DailyLimit, assertThrows(SummaryRace.Lost::class.java) { race() }.problem)
            assertEquals(2, server.requests.size)
        }
    }

    @Test
    fun startsWithoutTheListOfModelsAndKeepsItForLater() {
        val list = """{"models":[{"name":"models/gemini-9-flash","inputTokenLimit":7,"supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-9-flash-lite","inputTokenLimit":8,"supportedGenerationMethods":["generateContent"]}]}"""
        FakeServer { request ->
            when {
                request.path.startsWith("/models?") -> 200 to list
                request.path.contains("latest") -> 404 to """{"error":{"code":404,"message":"Not found"}}"""
                else -> 200 to FakeServer.pause(100) + part("Done", "STOP")
            }
        }.use { server ->
            val memory = SummaryRace.Memory()
            assertEquals("gemini-9-flash-lite", within(2000) { SummaryRace(GeminiClient("k", server.url), memory, patient).run() }.model.id)
            assertTrue(server.requests.any { it.model == "gemini-flash-lite-latest" })
            assertEquals(listOf("gemini-9-flash-lite", "gemini-9-flash"), memory.models.map { it.id })
            assertEquals(8, memory.models[0].inputTokens)

            val asked = server.requests.size
            memory.modelsAt = System.currentTimeMillis()
            SummaryRace(GeminiClient("k", server.url), memory, patient).run()
            assertEquals(asked + 1, server.requests.size)
            // An old list serves while a new one is on its way.
            memory.modelsAt = 1
            SummaryRace(GeminiClient("k", server.url), memory, patient).run()
            assertEquals(asked + 3, server.requests.size)
            assertTrue(memory.modelsAt > 1)
        }
        FakeServer { overloaded }.use { server ->
            val timing = SummaryRace.Timing(gaps = listOf(20_000), rests = emptyList())
            val lost = assertThrows(SummaryRace.Lost::class.java) {
                within(2000) { SummaryRace(GeminiClient("k", server.url), SummaryRace.Memory(), timing).run() }
            }
            assertEquals(GeminiClient.Problem.Unavailable, lost.problem)
        }
    }

    @Test
    fun endsAtOnceWhenCanceled() {
        FakeServer { 200 to FakeServer.pause(500) + part("One") + FakeServer.pause(500) + part("Two", "STOP") }.use { server ->
            val race = SummaryRace(GeminiClient("k", server.url), memory("a", "b"), patient)
            thread { Thread.sleep(200); race.cancel() }
            val failure = assertThrows(GeminiClient.Failure::class.java) { within(450) { race.run() } }
            assertEquals("Canceled", failure.message)
            Thread.sleep(1200)
            assertFalse(server.requests.single().answered)
        }
    }

    @Test
    fun keepsWhatItKnowsOfTheModels() {
        val memory = SummaryRace.Memory(models("a", "b"), 5, "b", mutableMapOf("a" to 7L), mutableMapOf("b" to 1766390400000L))
        val copy = SummaryRace.Memory.fromJson(memory.toJson())
        assertEquals(listOf("a" to 1000, "b" to 1000), copy.models.map { it.id to it.inputTokens })
        assertEquals(5, copy.modelsAt)
        assertEquals("b", copy.preferred)
        assertEquals(mapOf("a" to 7L), copy.spentUntil)
        assertEquals(mapOf("b" to 1766390400000L), copy.busyUntil)
        assertNull(SummaryRace.Memory.fromJson(SummaryRace.Memory().toJson()).preferred)
        assertEquals(emptyList<Any>(), SummaryRace.Memory.fromJson(null).models)
        assertEquals(emptyList<Any>(), SummaryRace.Memory.fromJson("{").models)
    }
}
