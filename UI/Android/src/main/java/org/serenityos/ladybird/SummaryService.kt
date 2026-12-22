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
import com.google.ai.edge.litertlm.Conversation
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.SamplerConfig
import com.google.ai.edge.litertlm.ThinkingConfig
import java.util.concurrent.Executors

/** Bound only while the summary dialog is open. Keep HTML parsing and native inference out of the UI process. */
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
            val request = Request(client)
            if (current != null) {
                page?.close()
                runCatching { request.send(ERROR, getString(R.string.summary_busy)) }
            } else {
                current = request
                worker.execute { request.run(command, page, inlineSource, romanian) }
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

        @Synchronized fun cancel() {
            canceled = true
            conversation?.cancelProcess()
        }

        private fun checkActive() = check(!canceled)

        fun send(kind: Int, text: String = "", index: Int = 0, count: Int = 0) {
            checkActive()
            client.send(Message.obtain(null, kind, index, count).apply { data.putString("text", text) })
        }

        private fun readText(page: SharedMemory): String {
            val buffer = page.mapReadOnly()
            return try {
                buffer.asCharBuffer().toString()
            } finally {
                SharedMemory.unmap(buffer)
            }
        }

        fun run(command: Int, page: SharedMemory?, inlineSource: String?, romanian: Boolean) {
            val model = SummaryModel(this@SummaryService)
            var error = when (command) {
                INSTALL -> R.string.summary_download_failed
                REMOVE -> R.string.summary_remove_failed
                else -> R.string.summary_failed
            }
            var result: String? = null
            try {
                checkActive()
                when (command) {
                    INSTALL -> model.install(::checkActive) { percent ->
                        send(STATUS, if (percent == 100) getString(R.string.summary_checking)
                            else getString(R.string.summary_downloading, percent))
                    }
                    REMOVE -> check(model.delete())
                    SUMMARIZE, SUMMARIZE_TEXT -> {
                        error = R.string.summary_transfer_failed
                        val source = inlineSource ?: readText(checkNotNull(page))
                        error = R.string.summary_empty
                        val text = if (command == SUMMARIZE_TEXT) source else ArticleSummary.extract(source)
                        check(text.isNotBlank())
                        error = R.string.summary_failed
                        val parts = ArticleSummary.split(text)
                        send(STATUS, getString(R.string.summary_loading))
                        val engine = Engine(EngineConfig(
                            modelPath = model.model.absolutePath,
                            backend = Backend.CPU(threadCount = 4),
                            maxNumTokens = ArticleSummary.CONTEXT,
                            cacheDir = ":nocache"
                        ))
                        engine.initialize()
                        result = engine.use {
                            ArticleSummary.summarize(parts, romanian, { index, count ->
                                if (index == 0) send(STATUS, getString(R.string.summary_combining))
                                else send(PASSAGE, parts[index - 1], index, count)
                            }) { prompt, final -> generate(engine, prompt, final) }
                        }
                    }
                }
                error = 0
            } catch (_: SummaryModel.NoSpace) {
                error = R.string.summary_space
            } catch (_: SummaryModel.Metered) {
                error = R.string.summary_metered
            } catch (_: Exception) {
                // Don't log the prompt or exceptions containing page data.
            } catch (_: LinkageError) {
                error = R.string.summary_failed
            } finally {
                page?.close()
                Handler(mainLooper).post {
                    current = null
                    runCatching {
                        if (command == SUMMARIZE && (error == R.string.summary_empty || error == R.string.summary_transfer_failed))
                            send(RETRY_TEXT)
                        else if (error != 0) send(ERROR, getString(error))
                        else if (result != null) send(RESULT, result)
                        else send(DONE)
                    }
                }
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
