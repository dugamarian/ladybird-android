/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.Service
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.SharedMemory
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.SamplerConfig
import com.google.ai.edge.litertlm.ThinkingConfig
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import org.serenityos.ladybird.OnlineSummary.toJson

/**
 * Bound only while the summary panel is open, or the model is downloaded or removed. Keep HTML parsing, native inference
 * and the requests to the Gemini API out of the UI process.
 */
class SummaryService : Service() {
    companion object {
        const val INSTALL = 1
        const val REMOVE = 2
        /**
         * Summarizes an article, or answers the "question" about it. The page is in "source" or in shared memory, as HTML,
         * or as text if arg2 is 1. With a "key", this asks Gemini, and without one the model on the device. For Gemini,
         * the service keeps the article under its "id", so further requests with that needn't come with the page.
         */
        const val SUMMARIZE = 3
        const val CANCEL = 4
        const val STATUS = 5
        const val PASSAGE = 6
        const val RESULT = 7
        const val ERROR = 8
        const val DONE = 9
        /** The service doesn't have the article, so the request has to come again with the page. */
        const val NEEDS_PAGE = 10
        /** The page's HTML has no text to read, so the request has to come again with the text that the page shows. */
        const val NEEDS_TEXT = 11
        const val RESULT_ONLINE = 12
        /** What Gemini has written so far. */
        const val PARTIAL = 13

        // Do not open two engines, or overwrite a download still winding down after the panel closed.
        private val worker = Executors.newSingleThreadExecutor()

        // The summary of an abstract now is better than one of the article much later.
        private const val EUROPE_PMC_SECONDS = 5L
    }

    private var current: Request? = null
    // The last one that Gemini was asked about, with its ID. Only the worker uses it.
    private var kept: Pair<String, OnlineSummary.Article>? = null

    private val endpoint = Messenger(Handler(Looper.getMainLooper()) { message ->
        if (message.what == CANCEL) {
            if (current?.client == message.replyTo) current?.cancel()
        } else {
            val request = Request(message)
            // One that is winding down only delays the next, such as when the user picks another language.
            if (current?.canceled == false) {
                request.refuse()
            } else {
                current = request
                worker.execute(request::run)
            }
        }
        true
    })

    override fun onBind(intent: Intent) = endpoint.binder

    override fun onDestroy() {
        current?.cancel()
        super.onDestroy()
    }

    /** There's no article to read, for a [reason] to tell the user, unless what's [missing] comes, if that can help. */
    private class Unread(val reason: Int, val missing: Int?) : Exception()

    private inner class Request(message: Message) {
        val client: Messenger = message.replyTo
        private val command = message.what
        private val romanian = message.arg1 == 1
        private val isText = message.arg2 == 1
        private val page = message.obj as? SharedMemory
        private val source: String? = message.data.getString("source")
        private val key: String? = message.data.getString("key")
        private val id: String? = message.data.getString("id")
        private val question: String? = message.data.getString("question")

        @Volatile var canceled = false
            private set
        private var stop: (() -> Unit)? = null

        @Synchronized fun cancel() {
            canceled = true
            stop?.invoke()
        }

        private fun checkActive() = check(!canceled)

        /** Does [work], which [stop] ends from another thread. */
        private fun <T> cancelable(stop: () -> Unit, work: () -> T): T {
            synchronized(this) {
                checkActive()
                this.stop = stop
            }
            try {
                return work()
            } finally {
                synchronized(this) { this.stop = null }
            }
        }

        fun send(
            kind: Int, text: String = "", index: Int = 0, count: Int = 0, detail: String = "", numbers: List<String> = emptyList()
        ) {
            checkActive()
            client.send(Message.obtain(null, kind, index, count).apply {
                data.putString("text", text)
                data.putString("detail", detail)
                data.putStringArrayList("numbers", ArrayList(numbers))
            })
        }

        private fun readText(page: SharedMemory): String {
            val buffer = page.mapReadOnly()
            return try {
                buffer.asCharBuffer().toString()
            } finally {
                SharedMemory.unmap(buffer)
            }
        }

        fun refuse() {
            page?.close()
            runCatching { send(ERROR, getString(R.string.summary_busy)) }
        }

        fun run() {
            val model = SummaryModel(this@SummaryService)
            var error: String? = getString(when {
                command == INSTALL -> R.string.summary_download_failed
                command == REMOVE -> R.string.summary_remove_failed
                key != null -> R.string.summary_online_unknown
                else -> R.string.summary_failed
            })
            var detail = ""
            var wrongKey = false
            var missing: Int? = null
            var result: String? = null
            var online: String? = null
            var numbers = emptyList<String>()
            try {
                checkActive()
                when (command) {
                    INSTALL -> model.install(::checkActive) { percent ->
                        send(STATUS, if (percent == 100) getString(R.string.summary_checking)
                            else getString(R.string.summary_downloading, percent))
                    }
                    REMOVE -> check(model.delete())
                    SUMMARIZE -> if (key != null) {
                        online = askGemini(article(key), key).toJson()
                    } else {
                        val article = read()
                        val text = summarizeOnDevice(model, article.text)
                        // The device's model cites passages as [1] or [2, 3], which aren't figures of the article.
                        numbers = Evidence.Source(article.text).unsupportedNumbers(text.replace(Regex("\\[[\\d,\\s–-]+]"), ""))
                        result = text
                    }
                }
                error = null
            } catch (unread: Unread) {
                missing = unread.missing
                error = getString(unread.reason)
            } catch (lost: SummaryRace.Lost) {
                wrongKey = lost.problem == GeminiClient.Problem.Key
                error = when (lost.problem) {
                    GeminiClient.Problem.Key -> getString(R.string.summary_key_rejected)
                    GeminiClient.Problem.DailyLimit -> getString(R.string.summary_daily_limit)
                    GeminiClient.Problem.Network -> getString(R.string.summary_offline)
                    GeminiClient.Problem.Unavailable, GeminiClient.Problem.RateLimited -> getString(R.string.summary_overloaded)
                    GeminiClient.Problem.Declined -> getString(R.string.summary_declined)
                    // Google's explanation, which has no page data, such as that the country has no free use.
                    GeminiClient.Problem.Other -> getString(R.string.summary_online_failed, lost.message.orEmpty())
                }
                detail = lost.tried.joinToString("\n") {
                    getString(R.string.summary_tried, it.model, (it.millis + 500) / 1000, it.message.lineSequence().first().take(120))
                }
            } catch (_: SummaryModel.NoSpace) {
                error = getString(R.string.summary_space)
            } catch (_: SummaryModel.Metered) {
                error = getString(R.string.summary_metered)
            } catch (_: Exception) {
                // Don't log the prompt or exceptions containing page data.
            } catch (_: LinkageError) {
                error = getString(R.string.summary_failed)
            } finally {
                page?.close()
                Handler(mainLooper).post {
                    if (current === this) current = null
                    runCatching {
                        when {
                            missing != null -> send(missing!!)
                            error != null -> send(ERROR, error!!, index = if (wrongKey) 1 else 0, detail = detail)
                            online != null -> send(RESULT_ONLINE, online!!)
                            result != null -> send(RESULT, result!!, numbers = numbers)
                            else -> send(DONE)
                        }
                    }
                }
            }
        }

        /** The article of the page that came with the request. */
        private fun read(): ArticleSource {
            var reason = R.string.summary_transfer_failed
            try {
                val content = source ?: readText(checkNotNull(page))
                reason = R.string.summary_empty
                val article = if (isText) ArticleSource(ScholarlyArticle.tidy(content)) else ScholarlyArticle.read(content)
                check(article.text.isNotBlank())
                return article
            } catch (_: Exception) {
                throw Unread(reason, if (source == null && page == null) NEEDS_PAGE else if (isText) null else NEEDS_TEXT)
            }
        }

        /** The article that the request is about, which the service keeps for the next one. */
        private fun article(key: String): OnlineSummary.Article {
            kept?.takeIf { it.first == id }?.let { return it.second }
            if (source != null || page != null) thread(isDaemon = true) { GeminiClient(key).connect() }
            var article = read()
            var fromEuropePmc = false
            if (article.abstractOnly && (article.doi != null || article.pmid != null)) {
                send(STATUS, getString(R.string.summary_europe_pmc))
                fullText(article)?.takeIf { it.length > article.text.length }?.let {
                    article = article.withText(it)
                    fromEuropePmc = true
                }
            }
            return OnlineSummary.Article(article, fromEuropePmc).also { kept = id.orEmpty() to it }
        }

        private fun askGemini(article: OnlineSummary.Article, key: String): OnlineSummary.Result {
            // Which models a key can use, and how much of their free use is left, is another matter for another key.
            val preferences = getSharedPreferences("summary_models", MODE_PRIVATE)
            val owner = MessageDigest.getInstance("SHA-256").digest(key.toByteArray()).take(8).joinToString("") { "%02x".format(it) }
            val memory = SummaryRace.Memory.fromJson(preferences.getString("memory", null).takeIf { preferences.getString("key", null) == owner })
            val race = SummaryRace(GeminiClient(key), memory)
            try {
                return cancelable(race::cancel) {
                    OnlineSummary.write(
                        race, article, romanian, question?.let(OnlineSummary::questionFromJson),
                        asked = { send(STATUS, getString(R.string.summary_waiting_for, it.joinToString(", "))) },
                        publish = { send(PARTIAL, it.toJson()) }
                    )
                }
            } finally {
                preferences.edit().clear().putString("key", owner).putString("memory", memory.toJson()).apply()
            }
        }

        private fun fullText(article: ArticleSource): String? {
            val europePmc = EuropePmc()
            val search = FutureTask { europePmc.fullText(article.doi, article.pmid) }
            thread(isDaemon = true) { search.run() }
            return try {
                cancelable({ search.cancel(true) }) { search.get(EUROPE_PMC_SECONDS, TimeUnit.SECONDS) }
            } catch (_: Exception) {
                null
            } finally {
                europePmc.cancel()
            }
        }

        private fun summarizeOnDevice(model: SummaryModel, text: String): String {
            val parts = ArticleSummary.split(text)
            send(STATUS, getString(R.string.summary_loading))
            val engine = Engine(EngineConfig(
                modelPath = model.model.absolutePath,
                backend = Backend.CPU(threadCount = 4),
                maxNumTokens = ArticleSummary.CONTEXT,
                cacheDir = ":nocache"
            ))
            engine.initialize()
            return engine.use {
                ArticleSummary.summarize(parts, romanian, { index, count ->
                    if (index == 0) send(STATUS, getString(R.string.summary_combining))
                    else send(PASSAGE, parts[index - 1], index, count)
                }) { prompt, final -> generate(engine, prompt, final) }
            }
        }

        private fun generate(engine: Engine, prompt: String, final: Boolean): String {
            checkActive()
            val config = ConversationConfig(
                systemInstruction = Contents.of(ArticleSummary.INSTRUCTION),
                automaticToolCalling = false,
                thinkingConfig = ThinkingConfig(enableThinking = false),
                samplerConfig = SamplerConfig(topK = 16, topP = 0.9, temperature = 0.15),
                maxOutputToken = if (final) 1024 else 384
            )
            // A fresh conversation for each part keeps the context bounded and independent of previous pages.
            return engine.createConversation(config).use { chat ->
                cancelable(chat::cancelProcess) { chat.sendMessage(prompt).toString() }
            }
        }
    }
}
