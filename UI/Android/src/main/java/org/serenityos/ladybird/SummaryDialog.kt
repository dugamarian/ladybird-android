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
import android.graphics.Typeface
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.SharedMemory
import android.system.OsConstants
import android.text.InputType
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.StyleSpan
import android.view.View
import android.view.WindowManager
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.RadioGroup
import android.widget.TextView
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.radiobutton.MaterialRadioButton
import kotlin.concurrent.thread

internal class SummaryDialog(private val activity: LadybirdActivity, private val tab: Tab) {
    private val model = SummaryModel(activity)
    private val keys = SummaryKeys(activity)
    private val url = tab.url
    private val preferences = activity.getSharedPreferences("summary", Context.MODE_PRIVATE)

    private fun dialog() = MaterialAlertDialogBuilder(activity)

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density).toInt()

    fun show() {
        if (activity.isFinishing || activity.isDestroyed) return
        // Gemini unless the model on the device is there and was chosen last.
        var online = preferences.getBoolean("online", !model.model.exists())
        var romanian = preferences.getInt("language", 0) == 0
        val view = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(8), dp(24), 0)
            addView(choice(R.string.summary_engine, listOf(
                activity.getString(R.string.summary_engine_online),
                activity.getString(if (model.model.exists()) R.string.summary_engine_device else R.string.summary_engine_device_download),
            ), if (online) 0 else 1) { online = it == 0 })
            addView(choice(R.string.summary_language, listOf("Română", "English"), if (romanian) 0 else 1) { romanian = it == 0 })
        }
        dialog().setTitle(R.string.summary_action)
            .setView(view)
            .setPositiveButton(R.string.summary_start) { _, _ ->
                if (!tab.isIncognito)
                    preferences.edit().putInt("language", if (romanian) 0 else 1).putBoolean("online", online).apply()
                start(online, romanian)
            }
            .setNegativeButton(android.R.string.cancel, null)
            .setNeutralButton(R.string.summary_manage) { _, _ -> manage() }
            .show()
    }

    private fun choice(label: Int, options: List<String>, selected: Int, onSelect: (Int) -> Unit): View {
        val group = RadioGroup(activity)
        val buttons = options.map { option ->
            MaterialRadioButton(activity).apply {
                id = View.generateViewId()
                text = option
                group.addView(this)
            }
        }
        group.check(buttons[selected].id)
        group.setOnCheckedChangeListener { _, id -> onSelect(buttons.indexOfFirst { it.id == id }) }
        return LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, dp(8), 0, dp(8))
            addView(TextView(activity).apply {
                setText(label)
                setTextAppearance(com.google.android.material.R.style.TextAppearance_Material3_TitleSmall)
            })
            addView(group)
        }
    }

    private fun start(online: Boolean, romanian: Boolean) {
        when {
            online -> keys.load()?.let { Operation(SummaryService.SUMMARIZE, romanian, it).start() } ?: askKey { start(true, romanian) }
            model.model.exists() -> Operation(SummaryService.SUMMARIZE, romanian).start()
            else -> dialog().setTitle(R.string.summary_engine_device)
                .setMessage(R.string.summary_setup)
                .setPositiveButton(R.string.download) { _, _ -> Operation(SummaryService.INSTALL).start() }
                .setNegativeButton(android.R.string.cancel, null)
                .show()
        }
    }

    private fun manage() {
        val actions = mutableListOf<Pair<Int, () -> Unit>>()
        actions.add((if (keys.exists) R.string.summary_change_key else R.string.summary_set_key) to { askKey(null) })
        if (keys.exists) actions.add(R.string.summary_remove_key to { keys.clear() })
        if (model.started) actions.add(R.string.summary_remove to ::confirmRemoval)
        dialog().setTitle(R.string.summary_manage)
            .setItems(actions.map { activity.getString(it.first) }.toTypedArray()) { _, which -> actions[which].second() }
            .setNegativeButton(R.string.close, null)
            .show()
    }

    private fun confirmRemoval() {
        dialog().setMessage(R.string.summary_remove_question)
            .setPositiveButton(R.string.delete) { _, _ -> Operation(SummaryService.REMOVE).start() }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    /** Asks for a key of the Gemini API, saying what Google gets, and then runs [then], if any. */
    private fun askKey(then: (() -> Unit)?) {
        val field = EditText(activity).apply {
            hint = activity.getString(R.string.summary_key_hint)
            isSingleLine = true
            // Neither suggestions nor the keyboard's dictionary should learn it.
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        }
        val container = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(8), dp(20), 0)
            addView(field)
        }
        val dialog = dialog().setTitle(R.string.summary_key_title)
            .setMessage(R.string.summary_key_message)
            .setView(container)
            .setPositiveButton(R.string.save, null)
            .setNegativeButton(android.R.string.cancel, null)
            .setNeutralButton(R.string.summary_get_key) { _, _ -> activity.openInNewTab("https://aistudio.google.com/apikey") }
            .create()
        // A key that can't be one keeps the dialog open, to be put right.
        dialog.setOnShowListener {
            dialog.getButton(DialogInterface.BUTTON_POSITIVE).setOnClickListener {
                val key = field.text.toString().trim()
                // Google has more than one form of key, so only what no key or HTTP header can hold is refused.
                if (!Regex("[!-~]{20,}").matches(key)) {
                    field.error = activity.getString(R.string.summary_key_invalid)
                    return@setOnClickListener
                }
                if (!keys.save(key)) {
                    field.error = activity.getString(R.string.summary_key_unsaved)
                    return@setOnClickListener
                }
                dialog.dismiss()
                then?.invoke()
            }
        }
        dialog.show()
    }

    private inner class Operation(private val command: Int, private val romanian: Boolean = false, private val key: String? = null) :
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
                    SummaryService.STATUS -> show(text)
                    SummaryService.PASSAGE -> {
                        passages.add(text)
                        show(activity.getString(R.string.summary_part, message.arg1, message.arg2))
                    }
                    SummaryService.RETRY_TEXT -> requestPage(renderedText = true)
                    SummaryService.ERROR -> fail(text)
                    SummaryService.RESULT -> {
                        progress.dismiss()
                        showResult(text, passages, message.data.getStringArrayList("numbers").orEmpty())
                    }
                    SummaryService.RESULT_ONLINE -> {
                        progress.dismiss()
                        runCatching { OnlineSummary.fromJson(text) }.onSuccess { showOnlineResult(it) }.onFailure { fail() }
                    }
                    SummaryService.DONE -> {
                        progress.dismiss()
                        if (command == SummaryService.INSTALL) this@SummaryDialog.show()
                    }
                }
            }
            true
        })

        // The seconds that pass show that it still works when a model takes long to answer.
        private var message = activity.getString(R.string.summary_preparing)
        private var ticks = 0
        private val clock = Handler(Looper.getMainLooper())
        private val tick = object : Runnable {
            override fun run() {
                if (!progress.isShowing) return
                show(message)
                ticks++
                clock.postDelayed(this, 1000)
            }
        }

        private fun show(text: String) {
            message = text
            progress.setMessage(activity.getString(R.string.summary_elapsed, text, ticks))
        }

        fun start() {
            activity.lifecycle.addObserver(this)
            progress.setCanceledOnTouchOutside(false)
            progress.setOnDismissListener { release() }
            progress.show()
            tick.run()
            progress.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            bound = activity.bindService(Intent(activity, SummaryService::class.java), this, Context.BIND_AUTO_CREATE)
            if (!bound) fail()
        }

        private fun release() {
            activity.lifecycle.removeObserver(this)
            clock.removeCallbacks(tick)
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
            val builder = dialog().setMessage(reason).setPositiveButton(R.string.close, null)
            // Without the network, or with Gemini's free use spent, the model on the device can still summarize.
            if (key != null && command == SummaryService.SUMMARIZE && model.model.exists())
                builder.setNeutralButton(R.string.summary_on_device) { _, _ -> Operation(SummaryService.SUMMARIZE, romanian).start() }
            builder.show()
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
            if (renderedText) show(activity.getString(R.string.summary_reading_text))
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
            if (key != null) message.data.putString("key", key)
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

    private fun showSelectable(builder: MaterialAlertDialogBuilder) =
        builder.show().also { it.findViewById<TextView>(android.R.id.message)?.setTextIsSelectable(true) }

    private fun copy(title: String, text: CharSequence) {
        activity.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(title, text.toString()))
    }

    private fun showResult(text: String, passages: List<String>, numbers: List<String>) {
        val title = activity.getString(R.string.summary_action)
        val check = if (numbers.isEmpty()) "" else "\n\n" + activity.getString(R.string.summary_numbers_missing, numbers.joinToString(", "))
        val result = showSelectable(dialog().setTitle(title)
            .setMessage("$text$check\n\n${activity.getString(R.string.summary_warning)}")
            .setPositiveButton(R.string.close, null)
            .setNegativeButton(R.string.copy, null)
            .setNeutralButton(R.string.summary_sources, null))
        result.getButton(DialogInterface.BUTTON_NEGATIVE).setOnClickListener { copy(title, text) }
        // Keep the summary open underneath so Back always returns to it at the same scroll position.
        result.getButton(DialogInterface.BUTTON_NEUTRAL).setOnClickListener {
            val labels = passages.mapIndexed { i, part -> "[${i + 1}] ${part.trim().take(80)}…" }.toTypedArray()
            dialog().setTitle(R.string.summary_sources)
                .setItems(labels) { _, i ->
                    showSelectable(dialog().setTitle(activity.getString(R.string.summary_source, i + 1))
                        .setMessage(passages[i])
                        .setPositiveButton(R.string.close, null))
                }
                .setNegativeButton(R.string.close, null)
                .show()
        }
    }

    private fun mark(point: OnlineSummary.Point) = when (point.match) {
        Evidence.Match.Found -> "✓"
        Evidence.Match.Close -> "≈"
        Evidence.Match.Missing -> "⚠"
        Evidence.Match.None -> "∗"
    } + if (point.numbers.isEmpty()) "" else " ⚠ " + point.numbers.joinToString(", ")

    private fun showOnlineResult(result: OnlineSummary.Result) {
        val text = SpannableStringBuilder()
        fun bold(value: String) {
            val start = text.length
            text.append(value)
            text.setSpan(StyleSpan(Typeface.BOLD), start, text.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
        if (result.tldr.isNotEmpty()) {
            bold(result.tldr)
            if (result.tldrNumbers.isNotEmpty()) text.append(" ⚠ ").append(result.tldrNumbers.joinToString(", "))
            text.append('\n')
        }
        for (section in result.sections) {
            text.append('\n')
            if (section.heading.isNotEmpty()) {
                bold(section.heading)
                text.append('\n')
            }
            for (point in section.points)
                text.append("• ").append(point.text).append(' ').append(mark(point)).append('\n')
        }
        // What the reader needs to know of what the summary rests on, from the browser rather than the model.
        val notes = buildList {
            if (result.preprint) add(activity.getString(R.string.summary_note_preprint))
            if (result.fromEuropePmc) add(activity.getString(R.string.summary_note_europe_pmc))
            else if (result.abstractOnly) add(activity.getString(R.string.summary_note_abstract, result.words))
            result.shortenedTo?.let { add(activity.getString(R.string.summary_note_shortened, it)) }
        }
        text.append('\n')
        for (note in notes) text.append("⚠ ").append(note).append('\n')
        text.append(activity.getString(R.string.summary_legend)).append("\n\n")
        text.append(activity.getString(R.string.summary_by_gemini, result.model, result.words))

        val title = activity.getString(R.string.summary_action)
        val dialog = showSelectable(dialog().setTitle(title)
            .setMessage(text)
            .setPositiveButton(R.string.close, null)
            .setNegativeButton(R.string.copy, null)
            .setNeutralButton(R.string.summary_quotes, null))
        dialog.getButton(DialogInterface.BUTTON_NEGATIVE).setOnClickListener { copy(title, text) }
        // Keep the summary open underneath so Back always returns to it at the same scroll position.
        dialog.getButton(DialogInterface.BUTTON_NEUTRAL).setOnClickListener { showQuotes(result) }
    }

    private fun showQuotes(result: OnlineSummary.Result) {
        val points = result.points
        val labels = points.map { "${mark(it)}  ${it.text.take(100)}" }.toTypedArray()
        dialog().setTitle(R.string.summary_quotes)
            .setItems(labels) { _, i ->
                val point = points[i]
                val text = SpannableStringBuilder(point.text)
                fun part(label: Int, value: String) {
                    text.append("\n\n")
                    val start = text.length
                    text.append(activity.getString(label))
                    text.setSpan(StyleSpan(Typeface.BOLD), start, text.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
                    text.append('\n').append(value)
                }
                when (point.match) {
                    Evidence.Match.None -> part(R.string.summary_quote, activity.getString(R.string.summary_quote_none))
                    Evidence.Match.Missing -> part(R.string.summary_quote, "“${point.quote}”\n" + activity.getString(R.string.summary_quote_missing))
                    else -> part(R.string.summary_quote, "“${point.quote}”")
                }
                point.context?.let { part(R.string.summary_quote_context, it) }
                if (point.numbers.isNotEmpty())
                    part(R.string.summary_quote_numbers, activity.getString(R.string.summary_numbers_missing, point.numbers.joinToString(", ")))
                showSelectable(dialog().setMessage(text).setPositiveButton(R.string.close, null))
            }
            .setNegativeButton(R.string.close, null)
            .show()
    }
}
