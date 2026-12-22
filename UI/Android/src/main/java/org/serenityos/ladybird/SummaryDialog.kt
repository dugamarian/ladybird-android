/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.DialogInterface
import android.content.Intent
import android.content.ServiceConnection
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.SharedMemory
import android.system.OsConstants
import android.view.WindowManager
import android.widget.TextView
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import kotlin.concurrent.thread

internal class SummaryDialog(private val activity: LadybirdActivity, private val tab: Tab) {
    private val model = SummaryModel(activity)
    private val url = tab.url
    private val preferences = activity.getSharedPreferences("summary", Context.MODE_PRIVATE)

    private fun dialog() = MaterialAlertDialogBuilder(activity)

    fun show() {
        if (activity.isFinishing || activity.isDestroyed) return
        val builder = dialog().setNegativeButton(android.R.string.cancel, null)
        if (model.model.exists()) {
            var language = preferences.getInt("language", 0)
            builder.setTitle(R.string.summary_language)
                .setSingleChoiceItems(arrayOf("Română", "English"), language) { _, selected -> language = selected }
                .setPositiveButton(R.string.summary_start) { _, _ ->
                    if (!tab.isIncognito) preferences.edit().putInt("language", language).apply()
                    Operation(SummaryService.SUMMARIZE, language == 0).start()
                }
        } else {
            builder.setTitle(R.string.summary_action)
                .setMessage(R.string.summary_setup)
                .setPositiveButton(R.string.download) { _, _ -> Operation(SummaryService.INSTALL).start() }
        }
        if (model.started) {
            builder.setNeutralButton(R.string.summary_remove) { _, _ ->
                dialog().setMessage(R.string.summary_remove_question)
                    .setPositiveButton(R.string.delete) { _, _ -> Operation(SummaryService.REMOVE).start() }
                    .setNegativeButton(android.R.string.cancel, null).show()
            }
        }
        builder.show()
    }

    private inner class Operation(private val command: Int, private val romanian: Boolean = false) :
        ServiceConnection, DefaultLifecycleObserver {
        private val passages = mutableListOf<String>()
        private val progress = dialog().setTitle(R.string.summary_action)
            .setMessage(R.string.summary_preparing)
            .setNegativeButton(R.string.stop, null)
            .create()
        private var bound = false
        private var service: Messenger? = null
        private val receiver = Messenger(Handler(Looper.getMainLooper()) { message ->
            if (progress.isShowing) {
                val text = message.data.getString("text").orEmpty()
                when (message.what) {
                    SummaryService.STATUS -> progress.setMessage(text)
                    SummaryService.PASSAGE -> {
                        passages.add(text)
                        progress.setMessage(activity.getString(R.string.summary_part, message.arg1, message.arg2))
                    }
                    SummaryService.RETRY_TEXT -> requestPage(renderedText = true)
                    SummaryService.ERROR -> fail(text)
                    SummaryService.RESULT -> {
                        progress.dismiss()
                        showResult(text, passages)
                    }
                    SummaryService.DONE -> {
                        progress.dismiss()
                        if (command == SummaryService.INSTALL) show()
                    }
                }
            }
            true
        })

        fun start() {
            activity.lifecycle.addObserver(this)
            progress.setCanceledOnTouchOutside(false)
            progress.setOnDismissListener { release() }
            progress.show()
            progress.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            bound = activity.bindService(Intent(activity, SummaryService::class.java), this, Context.BIND_AUTO_CREATE)
            if (!bound) fail()
        }

        private fun release() {
            activity.lifecycle.removeObserver(this)
            if (!bound) return
            bound = false
            runCatching { service?.send(request(SummaryService.CANCEL)) }
            activity.unbindService(this)
        }

        override fun onDestroy(owner: LifecycleOwner) {
            progress.dismiss()
            release()
        }

        private fun fail(reason: String = activity.getString(R.string.summary_failed)) {
            if (!progress.isShowing) return
            progress.dismiss()
            dialog().setMessage(reason).setPositiveButton(R.string.close, null).show()
        }

        private fun request(kind: Int) = Message.obtain(null, kind).apply {
            replyTo = receiver
            arg1 = if (romanian) 1 else 0
        }

        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            if (!progress.isShowing) return
            val remote = Messenger(binder)
            service = remote
            if (command != SummaryService.SUMMARIZE) {
                runCatching { remote.send(request(command)) }.onFailure { fail() }
                return
            }
            requestPage(renderedText = false)
        }

        private fun requestPage(renderedText: Boolean) {
            if (renderedText) progress.setMessage(activity.getString(R.string.summary_reading_text))
            tab.requestPageContent(renderedText) { content ->
                if (!progress.isShowing) return@requestPageContent
                when {
                    content == null -> fail(activity.getString(R.string.summary_unavailable))
                    !ArticleSummary.samePage(url, tab.url, content.url) -> fail(activity.getString(R.string.summary_changed))
                    content.body.isBlank() && !renderedText -> requestPage(renderedText = true)
                    content.body.isBlank() -> fail(activity.getString(R.string.summary_empty))
                    else -> sendPage(content.body, renderedText)
                }
            }
        }

        private fun sendPage(source: String, renderedText: Boolean) {
            val message = request(if (renderedText) SummaryService.SUMMARIZE_TEXT else SummaryService.SUMMARIZE)
            fun send(memory: SharedMemory? = null) {
                if (!progress.isShowing) return
                runCatching {
                    if (memory == null) message.data.putString("source", source)
                    else message.obj = memory
                    checkNotNull(service).send(message)
                }.onFailure {
                    if (renderedText) fail(activity.getString(R.string.summary_transfer_failed))
                    else requestPage(renderedText = true)
                }
            }

            // Keep small articles inline. Large documents cannot fit in a Binder transaction.
            if (source.length <= 24000) return send()
            thread(name = "Summary input") {
                val memory = runCatching { shareText(source) }.getOrNull()
                activity.runOnUiThread {
                    if (memory != null) memory.use { send(it) }
                    else if (progress.isShowing && !renderedText) requestPage(renderedText = true)
                    else fail(activity.getString(R.string.summary_transfer_failed))
                }
            }
        }

        private fun shareText(source: String): SharedMemory {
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

        override fun onServiceDisconnected(name: ComponentName) = fail()
        override fun onBindingDied(name: ComponentName) = fail()
        override fun onNullBinding(name: ComponentName) = fail()
    }

    private fun showResult(text: String, passages: List<String>) {
        val title = activity.getString(R.string.summary_action)
        val result = dialog().setTitle(title)
            .setMessage("$text\n\n${activity.getString(R.string.summary_warning)}")
            .setPositiveButton(R.string.close, null)
            .setNegativeButton(R.string.copy, null)
            .setNeutralButton(R.string.summary_sources, null)
            .show()
        result.findViewById<TextView>(android.R.id.message)?.setTextIsSelectable(true)
        result.getButton(DialogInterface.BUTTON_NEGATIVE).setOnClickListener {
            val clip = ClipData.newPlainText(title, text)
            activity.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
        }
        // Keep the summary open underneath so Back always returns to it at the same scroll position.
        result.getButton(DialogInterface.BUTTON_NEUTRAL).setOnClickListener {
            val labels = passages.mapIndexed { i, part -> "[${i + 1}] ${part.trim().take(80)}…" }.toTypedArray()
            dialog().setTitle(R.string.summary_sources)
                .setItems(labels) { _, i ->
                    dialog().setTitle(activity.getString(R.string.summary_source, i + 1))
                        .setMessage(passages[i])
                        .setPositiveButton(R.string.close, null)
                        .show().findViewById<TextView>(android.R.id.message)?.setTextIsSelectable(true)
                }
                .setNegativeButton(R.string.close, null)
                .show()
        }
    }
}
