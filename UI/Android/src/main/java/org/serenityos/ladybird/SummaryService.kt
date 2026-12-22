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
import android.os.SystemClock
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.Conversation
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.SamplerConfig
import com.google.ai.edge.litertlm.ThinkingConfig
import java.util.concurrent.Executors
import org.serenityos.ladybird.OnlineSummary.toJson

/**
 * Bound only while the summary dialog is open. Keep HTML parsing, native inference and the requests to the Gemini API
 * out of the UI process. A request with a "key" summarizes with Gemini, one without with the model on the device.
 */
class SummaryService : Service() {
    companion object {
        const val INSTALL = 1
        const val REMOVE = 2
        const val SUMMARIZE = 3
        const val CANCEL = 4
        const val STATUS = 5
        const val PASSAGE = 6
        const val RESULT = 7
        const val ERROR = 8
        const val DONE = 9
        const val SUMMARIZE_TEXT = 10
        const val RETRY_TEXT = 11
        const val RESULT_ONLINE = 12

        // Do not open two engines, or overwrite a download still winding down after the dialog closed.
        private val worker = Executors.newSingleThreadExecutor()
    }

    private var current: Request? = null

    private val endpoint = Messenger(Handler(Looper.getMainLooper()) { message ->
        val client = message.replyTo
        if (message.what == CANCEL) {
            if (current?.client == client) current?.cancel()
        } else {
            val command = message.what
            val romanian = message.arg1 == 1
            val page = message.obj as? SharedMemory
            val inlineSource = message.data.getString("source")
            val key = message.data.getString("key")
            val request = Request(client)
            if (current != null) {
                page?.close()
                runCatching { request.send(ERROR, getString(R.string.summary_busy)) }
            } else {
                current = request
                worker.execute { request.run(command, page, inlineSource, romanian, key) }
            }
        }
        true
    })

    override fun onBind(intent: Intent) = endpoint.binder

    override fun onDestroy() {
        current?.cancel()
        super.onDestroy()
    }

    private inner class Request(val client: Messenger) {
        @Volatile private var canceled = false
        private var conversation: Conversation? = null
        private var gemini: GeminiClient? = null
        private var europePmc: EuropePmc? = null

        @Synchronized fun cancel() {
            canceled = true
            conversation?.cancelProcess()
            gemini?.cancel()
            europePmc?.cancel()
        }

        private fun checkActive() = check(!canceled)

        fun send(kind: Int, text: String = "", index: Int = 0, count: Int = 0, numbers: List<String> = emptyList()) {
            checkActive()
            client.send(Message.obtain(null, kind, index, count).apply {
                data.putString("text", text)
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

        // A wait for the limit per minute of the Gemini API, which the dialog's Stop ends.
        private fun pause(millis: Long) {
            val end = SystemClock.elapsedRealtime() + millis
            while (true) {
                checkActive()
                val left = end - SystemClock.elapsedRealtime()
                if (left <= 0) return
                Thread.sleep(minOf(left, 250))
            }
        }

        fun run(command: Int, page: SharedMemory?, inlineSource: String?, romanian: Boolean, key: String?) {
            val model = SummaryModel(this@SummaryService)
            var error: String? = getString(when (command) {
                INSTALL -> R.string.summary_download_failed
                REMOVE -> R.string.summary_remove_failed
                else -> R.string.summary_failed
            })
            var retryText = false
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
                    SUMMARIZE, SUMMARIZE_TEXT -> {
                        retryText = command == SUMMARIZE
                        error = getString(R.string.summary_transfer_failed)
                        val source = inlineSource ?: readText(checkNotNull(page))
                        error = getString(R.string.summary_empty)
                        val article = if (command == SUMMARIZE_TEXT) ArticleSource(ScholarlyArticle.tidy(source))
                            else ScholarlyArticle.read(source)
                        check(article.text.isNotBlank())
                        retryText = false
                        if (key != null) {
                            error = getString(R.string.summary_online_unknown)
                            online = summarizeOnline(article, romanian, key).toJson()
                        } else {
                            error = getString(R.string.summary_failed)
                            val text = summarizeOnDevice(model, article.text, romanian)
                            // The device's model cites passages as [1] or [2, 3], which aren't figures of the article.
                            numbers = Evidence.Source(article.text).unsupportedNumbers(text.replace(Regex("\\[[\\d,\\s–-]+]"), ""))
                            result = text
                        }
                    }
                }
                error = null
            } catch (failure: GeminiClient.Failure) {
                error = when (failure.problem) {
                    GeminiClient.Problem.Key -> getString(R.string.summary_key_rejected)
                    GeminiClient.Problem.DailyLimit -> getString(R.string.summary_daily_limit)
                    GeminiClient.Problem.Network -> getString(R.string.summary_offline)
                    GeminiClient.Problem.Declined -> getString(R.string.summary_declined)
                    // Google's explanation, which has no page data, such as that the country has no free use.
                    else -> getString(R.string.summary_online_failed, failure.message.orEmpty())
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
                    current = null
                    runCatching {
                        when {
                            retryText -> send(RETRY_TEXT)
                            error != null -> send(ERROR, error!!)
                            online != null -> send(RESULT_ONLINE, online!!)
                            result != null -> send(RESULT, result!!, numbers = numbers)
                            else -> send(DONE)
                        }
                    }
                }
            }
        }

        private fun summarizeOnline(source: ArticleSource, romanian: Boolean, key: String): OnlineSummary.Result {
            var article = source
            var fromEuropePmc = false
            if (article.abstractOnly && (article.doi != null || article.pmid != null)) {
                send(STATUS, getString(R.string.summary_europe_pmc))
                val europePmc = EuropePmc()
                synchronized(this) {
                    checkActive()
                    this.europePmc = europePmc
                }
                europePmc.fullText(article.doi, article.pmid)?.takeIf { it.length > article.text.length }?.let {
                    article = article.withText(it)
                    fromEuropePmc = true
                }
            }
            val client = GeminiClient(key)
            synchronized(this) {
                checkActive()
                gemini = client
            }
            val preferences = getSharedPreferences("summary_models", MODE_PRIVATE)
            val now = System.currentTimeMillis()
            val memory = OnlineSummary.Memory(
                preferences.getString("preferred", null),
                preferences.all.mapNotNull { (name, value) ->
                    if (name.startsWith("until:") && value is Long && value > now) name.removePrefix("until:") to value else null
                }.toMap(mutableMapOf())
            )
            try {
                return OnlineSummary.summarize(client, article, romanian, memory, fromEuropePmc, sleep = ::pause) { model, wait, points ->
                    send(STATUS, when {
                        wait > 0 -> getString(R.string.summary_waiting, wait)
                        points > 0 -> getString(R.string.summary_writing, model, points)
                        else -> getString(R.string.summary_asking, model)
                    })
                }
            } finally {
                val editor = preferences.edit().clear().putString("preferred", memory.preferred)
                memory.unavailableUntil.forEach { (model, until) -> editor.putLong("until:$model", until) }
                editor.apply()
            }
        }

        private fun summarizeOnDevice(model: SummaryModel, text: String, romanian: Boolean): String {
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
                synchronized(this) {
                    checkActive()
                    conversation = chat
                }
                try {
                    chat.sendMessage(prompt).toString()
                } finally {
                    synchronized(this) { conversation = null }
                }
            }
        }
    }
}
