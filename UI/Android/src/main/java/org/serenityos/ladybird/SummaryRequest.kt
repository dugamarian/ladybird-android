/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.SharedMemory
import android.system.OsConstants
import kotlin.concurrent.thread
import org.serenityos.ladybird.OnlineSummary.toJson

/**
 * One request to the summary service, from connecting to it until it answers. For a summary, or a question about a page,
 * the [subject]'s tab gives the content of the page while the service's process starts.
 */
internal class SummaryRequest(
    private val context: Context,
    private val command: Int,
    private val subject: Subject? = null,
    private val onUpdate: (Update) -> Unit,
) : ServiceConnection {
    class Subject(
        val tab: Tab,
        val romanian: Boolean,
        /** A key of the Gemini API, which asks Gemini rather than the model on the device. */
        val key: String?,
        /** What the service keeps the article under for the next request, if that's for Gemini. */
        val id: String,
        /** Whether an earlier request has had the service read the page. */
        val isRead: Boolean,
        /** What to ask rather than for a summary. */
        val question: OnlineSummary.Question?,
    )

    sealed interface Update {
        class Status(val text: String) : Update
        /** The model on the device reads this passage, which its summary can cite by its number. */
        class Passage(val text: String, val number: Int, val count: Int) : Update
        /** What Gemini has written so far, or the whole summary or answer once it's finished. */
        class Online(val result: OnlineSummary.Result) : Update
        /** The summary by the model on the device, with the figures in it that the article doesn't have. */
        class Device(val text: String, val numbers: List<String>) : Update
        class Failed(val reason: String, val detail: String = "", val wrongKey: Boolean = false) : Update
        object Done : Update
    }

    private companion object {
        // A page answers at once, unless its scripts keep it from doing anything.
        const val PAGE_MILLIS = 10_000L

        // A Binder transaction can't hold a large document.
        const val INLINE_CHARS = 24_000
    }

    private val handler = Handler(Looper.getMainLooper())
    private val pageIsStuck = Runnable { fail(R.string.summary_unavailable) }
    private var active = false
    private var service: Messenger? = null
    // What to send once the service is there, and what it shares with it.
    private var pending: Message? = null
    private var memory: SharedMemory? = null
    private var sendsRenderedText = false

    private val receiver = Messenger(Handler(Looper.getMainLooper()) { message ->
        if (active) {
            val text = message.data.getString("text").orEmpty()
            when (message.what) {
                SummaryService.STATUS -> onUpdate(Update.Status(text))
                SummaryService.PASSAGE -> onUpdate(Update.Passage(text, message.arg1, message.arg2))
                SummaryService.PARTIAL -> runCatching { OnlineSummary.fromJson(text) }.onSuccess { onUpdate(Update.Online(it)) }
                SummaryService.NEEDS_PAGE -> requestPage(renderedText = false)
                SummaryService.NEEDS_TEXT -> requestPage(renderedText = true)
                SummaryService.ERROR ->
                    end(Update.Failed(text, message.data.getString("detail").orEmpty(), wrongKey = message.arg1 == 1))
                SummaryService.RESULT -> end(Update.Device(text, message.data.getStringArrayList("numbers").orEmpty()))
                SummaryService.RESULT_ONLINE ->
                    runCatching { OnlineSummary.fromJson(text) }.onSuccess { end(Update.Online(it)) }.onFailure { fail() }
                SummaryService.DONE -> end(Update.Done)
            }
        }
        true
    })

    fun start() {
        active = true
        if (!context.bindService(Intent(context, SummaryService::class.java), this, Context.BIND_AUTO_CREATE)) fail()
        else if (subject != null && !subject.isRead) requestPage(renderedText = false)
        else send(message(command))
    }

    fun cancel() {
        if (!active) return
        runCatching { service?.send(message(SummaryService.CANCEL)) }
        release()
    }

    private fun release() {
        active = false
        handler.removeCallbacks(pageIsStuck)
        memory?.close()
        memory = null
        // Even a service that couldn't be bound counts as bound.
        runCatching { context.unbindService(this) }
    }

    private fun end(update: Update) {
        if (!active) return
        release()
        onUpdate(update)
    }

    private fun fail(reason: Int = if (subject?.key != null) R.string.summary_online_unknown else R.string.summary_failed) =
        end(Update.Failed(context.getString(reason)))

    private fun message(kind: Int) = Message.obtain(null, kind).apply {
        replyTo = receiver
        if (subject == null || kind == SummaryService.CANCEL) return@apply
        arg1 = if (subject.romanian) 1 else 0
        data.putString("key", subject.key)
        data.putString("id", subject.id)
        data.putString("question", subject.question?.toJson())
    }

    private fun requestPage(renderedText: Boolean) {
        val tab = subject?.tab ?: return fail()
        onUpdate(Update.Status(context.getString(if (renderedText) R.string.summary_reading_text else R.string.summary_reading)))
        handler.postDelayed(pageIsStuck, PAGE_MILLIS)
        tab.requestPageContent(renderedText) { content ->
            if (!active) return@requestPageContent
            handler.removeCallbacks(pageIsStuck)
            when {
                content == null -> fail(R.string.summary_unavailable)
                // The tab has the address of the page that it loads, while it still shows another.
                !ArticleSummary.samePage(tab.url, content.url) -> fail(R.string.summary_changed)
                content.body.isBlank() && !renderedText -> requestPage(renderedText = true)
                content.body.isBlank() -> fail(R.string.summary_empty)
                else -> sendPage(content.body, renderedText)
            }
        }
    }

    private fun sendPage(source: String, renderedText: Boolean) {
        sendsRenderedText = renderedText
        val message = message(command)
        message.arg2 = if (renderedText) 1 else 0
        if (source.length <= INLINE_CHARS) {
            message.data.putString("source", source)
            return send(message)
        }
        thread(name = "Summary input") {
            val shared = runCatching { share(source) }.getOrNull()
            handler.post {
                if (!active) {
                    shared?.close()
                } else if (shared == null) {
                    pageWasNotSent()
                } else {
                    memory = shared
                    message.obj = shared
                    send(message)
                }
            }
        }
    }

    private fun send(message: Message) {
        val service = service
        if (service == null) {
            pending = message
            return
        }
        val sent = runCatching { service.send(message) }.isSuccess
        // The service has its own reference to it.
        memory?.close()
        memory = null
        if (!sent) if (command == SummaryService.SUMMARIZE) pageWasNotSent() else fail()
    }

    private fun pageWasNotSent() = if (sendsRenderedText) fail(R.string.summary_transfer_failed) else requestPage(renderedText = true)

    private fun share(source: String): SharedMemory {
        val memory = SharedMemory.create("Article", source.length * Char.SIZE_BYTES)
        try {
            val buffer = memory.mapReadWrite()
            try {
                buffer.asCharBuffer().put(source)
            } finally {
                SharedMemory.unmap(buffer)
            }
            check(memory.setProtect(OsConstants.PROT_READ))
            return memory
        } catch (e: Exception) {
            memory.close()
            throw e
        }
    }

    override fun onServiceConnected(name: ComponentName, binder: IBinder) {
        if (!active) return
        service = Messenger(binder)
        pending?.let {
            pending = null
            send(it)
        }
    }

    override fun onServiceDisconnected(name: ComponentName) = fail()
    override fun onBindingDied(name: ComponentName) = fail()
    override fun onNullBinding(name: ComponentName) = fail()
}
