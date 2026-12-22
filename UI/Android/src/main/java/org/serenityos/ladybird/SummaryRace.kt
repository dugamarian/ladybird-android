/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.time.Instant
import java.time.ZoneId
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import org.json.JSONArray
import org.json.JSONObject

/**
 * Asks several models of the Gemini API for the same summary, or the same answer to a question, and goes with the first
 * that begins to write it. A model with free use may be overloaded for minutes, or stay silent for as long, while another
 * writes within seconds. So the next model is asked as soon as one fails, or a moment after one that hasn't begun, and
 * the others are let go of once one writes.
 */
internal class SummaryRace(
    private val client: GeminiClient,
    private val memory: Memory,
    private val timing: Timing = Timing(),
    // The time of day, for the limits per day.
    private val now: () -> Long = System::currentTimeMillis,
) {
    /** In milliseconds. */
    class Timing(
        /** From asking a model to asking the next one while none writes: after the first, the second, and so on. */
        val gaps: List<Long> = listOf(1_500, 2_000, 2_500, 3_000),
        /** How long to wait for the first words of any model. */
        val patience: Long = 25_000,
        /** How long the model that writes may pause before the others are asked again. */
        val pause: Long = 8_000,
        /** How long to wait before asking again when every model was busy: the first time, the second, and no more. */
        val rests: List<Long> = listOf(2_000, 5_000),
    )

    /** What the last summaries showed of the models, for the next to begin with one that answers. */
    class Memory(
        var models: List<GeminiClient.Model> = emptyList(),
        var modelsAt: Long = 0,
        var preferred: String? = null,
        /** Until when a model has no free use left. */
        val spentUntil: MutableMap<String, Long> = mutableMapOf(),
        /** Until when a model that was overloaded or silent goes last. */
        val busyUntil: MutableMap<String, Long> = mutableMapOf(),
    ) {
        fun toJson(): String = JSONObject()
            .put("models", JSONArray(models.map { JSONObject().put("id", it.id).put("tokens", it.inputTokens) }))
            .put("modelsAt", modelsAt)
            .put("preferred", preferred)
            .put("spent", JSONObject(spentUntil.toMap()))
            .put("busy", JSONObject(busyUntil.toMap()))
            .toString()

        companion object {
            fun fromJson(text: String?): Memory = runCatching {
                val json = JSONObject(text!!)
                val models = json.getJSONArray("models")
                fun times(name: String) = json.getJSONObject(name).let { times -> times.keys().asSequence().associateWith { times.getLong(it) } }
                Memory(
                    (0 until models.length()).map { models.getJSONObject(it) }.map { GeminiClient.Model(it.getString("id"), it.getInt("tokens")) },
                    json.getLong("modelsAt"),
                    json.optString("preferred").ifEmpty { null },
                    times("spent").toMutableMap(),
                    times("busy").toMutableMap(),
                )
            }.getOrElse { Memory() }
        }
    }

    interface Listener {
        /** The models asked so far that haven't failed, while none writes. */
        fun onAsked(models: List<String>)

        /** What the model that writes has written so far. It can be another than before, which begins anew. */
        fun onText(model: GeminiClient.Model, text: String)
    }

    /** What came of asking a model that didn't write the summary. */
    class Tried(val model: String, val millis: Long, val message: String)

    class Lost(val problem: GeminiClient.Problem, message: String, val tried: List<Tried>) : Exception(message)

    class Answer(val model: GeminiClient.Model, val text: String)

    /** How to ask a model, which can refuse a setting for thinking or stop at a quote of a text it knows. */
    class Settings(val thinking: JSONObject?, val briefQuotes: Boolean)

    private class Attempt(val model: GeminiClient.Model, val thinking: List<JSONObject?>, val briefQuotes: Boolean, val startedAt: Long) {
        val call = GeminiClient.Call()
        var heardAt = startedAt
    }

    private sealed interface Event {
        class Text(val attempt: Attempt, val text: String) : Event
        class End(val attempt: Attempt, val reply: GeminiClient.Reply) : Event
        class Failed(val attempt: Attempt, val failure: GeminiClient.Failure) : Event
        /** What the API has, or null if it didn't say. */
        class Models(val models: List<GeminiClient.Model>?) : Event
        object Canceled : Event
    }

    private val events = LinkedBlockingDeque<Event>()
    private val listing = GeminiClient.Call()
    private var awaitsList = false
    private val queue = ArrayDeque<GeminiClient.Model>()
    private val running = mutableListOf<Attempt>()
    private val tried = mutableListOf<Tried>()
    private val failures = mutableListOf<GeminiClient.Failure>()
    // Those to ask again when all have failed.
    private val busy = mutableListOf<GeminiClient.Model>()
    private var writer: Attempt? = null
    private var quietSince = 0L
    private var asked = 0
    private var nextAt = 0L
    private var round = 0
    private lateinit var ask: (GeminiClient.Model, Settings) -> JSONObject
    private lateinit var listener: Listener

    private fun clock() = System.nanoTime() / 1_000_000

    /** Ends the race from another thread. */
    fun cancel() = events.addFirst(Event.Canceled)

    /** The summary or the answer, by the model that wrote it to its end. [ask] makes the request for a model. */
    fun run(ask: (GeminiClient.Model, Settings) -> JSONObject, listener: Listener): Answer {
        this.ask = ask
        this.listener = listener
        try {
            quietSince = clock()
            // The first summary doesn't wait for the list either: these names stand for the newest model of their kind.
            awaitsList = memory.models.isEmpty()
            queue.addAll(if (awaitsList) GUESSES else ordered(memory.models))
            if (queue.isEmpty()) throw Lost(GeminiClient.Problem.DailyLimit, "No model has free use left today", emptyList())
            if (now() - memory.modelsAt !in 0..LIST_AGE) list()
            next()
            while (true) {
                val wait = (due() - clock()).coerceAtLeast(0)
                when (val event = events.poll(wait, TimeUnit.MILLISECONDS)) {
                    null -> waited()
                    is Event.Canceled -> throw GeminiClient.Failure(GeminiClient.Problem.Other, "Canceled")
                    is Event.Models -> listed(event.models)
                    is Event.Text -> if (event.attempt in running) wrote(event)
                    is Event.End -> if (event.attempt in running) ended(event)?.let { return it }
                    is Event.Failed -> if (event.attempt in running) failed(event.attempt, event.failure)
                }
            }
        } finally {
            listing.cancel()
            running.forEach { it.call.cancel() }
        }
    }

    private fun due(): Long {
        writer?.let { return it.heardAt + timing.pause }
        val patience = quietSince + timing.patience
        return if (queue.isNotEmpty() && running.size < MOST) minOf(patience, nextAt) else patience
    }

    /** Something is due by now, if not for a millisecond that rounding took. */
    private fun waited() {
        val time = clock()
        val writer = writer
        when {
            writer != null -> if (time >= writer.heardAt + timing.pause)
                failed(writer, GeminiClient.Failure(GeminiClient.Problem.Unavailable, "Stopped writing"))
            time >= quietSince + timing.patience -> {
                running.toList().forEach { drop(it, GeminiClient.Failure(GeminiClient.Problem.Unavailable, "No answer")) }
                throw lost()
            }
            time >= nextAt -> next()
        }
    }

    private fun list() = thread(isDaemon = true) {
        events.add(Event.Models(runCatching { client.models(listing) }.getOrNull()))
    }

    private fun listed(models: List<GeminiClient.Model>?) {
        if (!models.isNullOrEmpty()) {
            memory.models = models
            memory.modelsAt = now()
        }
        // An older list was good enough for this summary, and the new one is for the next.
        if (!awaitsList) return
        awaitsList = false
        queue.addAll(ordered(models.orEmpty()))
        if (running.isEmpty()) proceed()
    }

    /** The models in the order to ask them, but for those without free use left. */
    private fun ordered(models: List<GeminiClient.Model>) = models
        .filter { (memory.spentUntil[it.id] ?: 0) <= now() }
        .sortedBy {
            when {
                (memory.busyUntil[it.id] ?: 0) > now() -> 2
                it.id == memory.preferred -> 0
                else -> 1
            }
        }

    private fun next() {
        val model = queue.removeFirstOrNull() ?: return
        start(model, thinking(model.id), briefQuotes = false)
        nextAt = clock() + timing.gaps.getOrElse(asked) { timing.gaps.last() }
        asked++
    }

    private fun start(model: GeminiClient.Model, thinking: List<JSONObject?>, briefQuotes: Boolean) {
        val attempt = Attempt(model, thinking, briefQuotes, clock())
        running.add(attempt)
        val request = ask(model, Settings(thinking.first(), briefQuotes))
        thread(isDaemon = true) {
            try {
                events.add(Event.End(attempt, client.generate(model.id, request, attempt.call) { events.add(Event.Text(attempt, it)) }))
            } catch (failure: GeminiClient.Failure) {
                events.add(Event.Failed(attempt, failure))
            } catch (e: Exception) {
                events.add(Event.Failed(attempt, GeminiClient.Failure(GeminiClient.Problem.Other, e.javaClass.simpleName)))
            }
        }
        if (writer == null) listener.onAsked(running.map { it.model.id })
    }

    private fun wrote(event: Event.Text) {
        var text = event.text
        // Only the newest text matters if several are waiting.
        while ((events.peek() as? Event.Text)?.attempt == event.attempt) text = (events.poll() as Event.Text).text
        if (text.isBlank()) return
        event.attempt.heardAt = clock()
        if (writer == null) {
            writer = event.attempt
            // The others weren't at fault, so they come first if this one stops.
            val others = running.filter { it != event.attempt }
            others.forEach { it.call.cancel() }
            running.removeAll(others)
            queue.addAll(0, others.map { it.model })
        }
        listener.onText(event.attempt.model, text)
    }

    private fun ended(event: Event.End): Answer? {
        val attempt = event.attempt
        val reply = event.reply
        when {
            // What a model wrote until its limit is still of use.
            reply.finishReason in setOf("STOP", "MAX_TOKENS", "") && reply.text.isNotBlank() -> {
                memory.preferred = attempt.model.id
                memory.busyUntil.remove(attempt.model.id)
                return Answer(attempt.model, reply.text)
            }
            // Gemini stops an answer that repeats much of a text it knows, as quotes might.
            reply.finishReason == "RECITATION" && !attempt.briefQuotes -> {
                leave(attempt)
                start(attempt.model, attempt.thinking, briefQuotes = true)
            }
            else -> failed(attempt, GeminiClient.Failure(GeminiClient.Problem.Declined, reply.finishReason.ifEmpty { "Empty answer" }))
        }
        return null
    }

    private fun leave(attempt: Attempt) {
        attempt.call.cancel()
        running.remove(attempt)
        if (writer != attempt) return
        writer = null
        quietSince = clock()
    }

    private fun drop(attempt: Attempt, failure: GeminiClient.Failure) {
        leave(attempt)
        val id = attempt.model.id
        tried.removeAll { it.model == id }
        tried.add(Tried(id, clock() - attempt.startedAt, failure.message.orEmpty()))
        failures.add(failure)
        when (failure.problem) {
            GeminiClient.Problem.DailyLimit -> memory.spentUntil[id] = nextPacificMidnight(now())
            GeminiClient.Problem.RateLimited, GeminiClient.Problem.Unavailable -> {
                memory.busyUntil[id] = now() + maxOf(failure.retryAfterMillis, BUSY)
                if (failure.retryAfterMillis <= (timing.rests.getOrNull(round) ?: -1)) busy.add(attempt.model)
            }
            // Gone since the list was made, so it's time for a new one.
            else -> if (failure.code == 404) {
                memory.models = memory.models.filter { it.id != id }
                memory.modelsAt = 0
            }
        }
    }

    private fun failed(attempt: Attempt, failure: GeminiClient.Failure) {
        // Which settings for thinking a model takes changes from one to the next, and a wrong one is an error.
        if (failure.code == 400 && failure.problem != GeminiClient.Problem.Key && attempt.thinking.size > 1) {
            leave(attempt)
            start(attempt.model, attempt.thinking.drop(1), attempt.briefQuotes)
            return
        }
        drop(attempt, failure)
        // The key is the same for every model, though one of them may be only for some keys.
        if (failure.problem == GeminiClient.Problem.Key && (failure.code != 403 || running.isEmpty())) throw lost()
        // So is the host.
        if (failures.count { it.problem == GeminiClient.Problem.Network } >= 2) throw lost()
        proceed()
    }

    /** Asks the next model after one has failed, or all that were busy once more after a rest. */
    private fun proceed() {
        when {
            queue.isNotEmpty() -> next()
            running.isNotEmpty() -> listener.onAsked(running.map { it.model.id })
            awaitsList -> Unit
            busy.isEmpty() -> throw lost()
            else -> {
                queue.addAll(busy)
                busy.clear()
                nextAt = clock() + timing.rests[round++]
            }
        }
    }

    /** The error of a race without a winner: what the user can do something about, or else what most models said. */
    private fun lost(): Lost {
        val problems = listOf(
            GeminiClient.Problem.Key, GeminiClient.Problem.Network, GeminiClient.Problem.Unavailable, GeminiClient.Problem.RateLimited,
            GeminiClient.Problem.Declined, GeminiClient.Problem.DailyLimit, GeminiClient.Problem.Other
        )
        val failure = failures.minByOrNull { problems.indexOf(it.problem) }
        return Lost(failure?.problem ?: GeminiClient.Problem.Other, failure?.message.orEmpty(), tried)
    }

    companion object {
        // How many models to wait for at once.
        private const val MOST = 4

        // A model that was overloaded or silent goes last for this long.
        private const val BUSY = 120_000L

        // Google adds and retires models every few weeks.
        private const val LIST_AGE = 24 * 60 * 60 * 1000L

        private val GUESSES = listOf("gemini-flash-lite-latest", "gemini-flash-latest").map { GeminiClient.Model(it, 0) }

        /**
         * The settings to try for how much a model thinks before it writes, the first that it takes. Left to itself, a
         * model can think for minutes, which a summary of a given text doesn't need. Flash-Lite hardly does.
         */
        fun thinking(model: String): List<JSONObject?> {
            fun level(name: String) = JSONObject().put("thinkingLevel", name)
            return when {
                "lite" in model -> listOf(null)
                Regex("gemini-[12]\\.").containsMatchIn(model) -> listOf(JSONObject().put("thinkingBudget", 0), null)
                // The larger ones refuse "minimal".
                "helium" in model || Regex("gemini-3(?:\\.[0-6])?-").containsMatchIn(model) -> listOf(level("minimal"), level("low"), null)
                else -> listOf(level("low"), null)
            }
        }

        /** The free limits per day start again at midnight in California. */
        fun nextPacificMidnight(now: Long): Long {
            val zone = ZoneId.of("America/Los_Angeles")
            return Instant.ofEpochMilli(now).atZone(zone).toLocalDate().plusDays(1).atStartOfDay(zone).toInstant().toEpochMilli()
        }
    }
}
