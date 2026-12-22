/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Typeface
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.BulletSpan
import android.text.style.ForegroundColorSpan
import android.text.style.StyleSpan
import android.util.TypedValue
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.isInvisible
import androidx.core.view.isVisible
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import org.serenityos.ladybird.databinding.ItemSummaryActionBinding
import org.serenityos.ladybird.databinding.ItemSummaryQuoteBinding
import org.serenityos.ladybird.databinding.ViewSummaryPanelBinding

/** A summary of the page that a tab shows, which the tab keeps for as long. Only one of [online] and [device] is there. */
internal class PageSummary(
    val page: String,
    val romanian: Boolean,
    val online: OnlineSummary.Result? = null,
    val device: Device? = null,
    val seconds: Int = 0,
) {
    /** What the model on the device wrote, with the passages that it cites and the figures that the article doesn't have. */
    class Device(val text: String, val passages: List<String>, val numbers: List<String>)
}

/**
 * The summary of a tab's page in a panel over the page, which the user can leave open while reading. It opens at once,
 * and shows the summary as the model writes it. A tap on a point shows the quote that it rests on, and from there where
 * that is in the page.
 */
internal class SummaryPanel(private val activity: AppCompatActivity, val tab: Tab, private val host: Host) {
    interface Host {
        fun openInNewTab(url: String)

        /** Shows where the page has [text], or stops that if it's empty. */
        fun findInPage(text: String)

        /** The panel is on its way out. */
        fun onSummaryClosed()
    }

    /** What the user has to know or do before there's a summary, or instead of one. */
    private class Notice(val text: String, val detail: String, val actions: List<Action>)

    private class Action(val label: Int, val run: () -> Unit)

    private val preferences = activity.getSharedPreferences("summary", Context.MODE_PRIVATE)
    private val setup = SummarySetup(activity, host::openInNewTab)
    private val handler = Handler(Looper.getMainLooper())
    private val page = tab.pageUrl.substringBefore('#')
    private var load = tab.loadStartTime

    private var online = preferences.getBoolean("online", setup.hasKey || !setup.hasModel)
    private var romanian = preferences.getInt("language", 0) == 0
    // What the user opens in incognito only leaves the device if they say so.
    private var mayAskGemini = !tab.isIncognito

    private lateinit var views: ViewSummaryPanelBinding
    private var closed = false
    private var request: SummaryRequest? = null
    private var startedAt = 0L
    // What the request does while no model writes.
    private var waiting: String? = null
    private var passages = mutableListOf<String>()
    private var summary: PageSummary? = null
    private var notice: Notice? = null
    private val openPoints = mutableSetOf<Int>()
    private var isLookingInPage = false
    private var hasMarkedPage = false

    private val tick = object : Runnable {
        override fun run() {
            renderHeader()
            handler.postDelayed(this, 1000)
        }
    }

    private fun string(id: Int, vararg values: Any) = activity.getString(id, *values)

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density).toInt()

    /** Shows the panel over what's in [parent], and again when the browser makes its views anew. */
    fun attach(parent: FrameLayout, topInset: Int) {
        val previous = if (::views.isInitialized) views.root else null
        (previous?.parent as? ViewGroup)?.removeView(previous)
        views = ViewSummaryPanelBinding.inflate(activity.layoutInflater, parent, false)
        val sheet = views.root
        ViewCompat.setAccessibilityPaneTitle(sheet, string(R.string.summary_title))
        sheet.topInset = topInset
        sheet.onDraggedAway = { close(animated = false) }
        views.header.setOnClickListener {
            sheet.resize(if (sheet.size == SummarySheet.Size.Header) SummarySheet.Size.Half else SummarySheet.Size.Header)
        }
        views.language.setOnClickListener { choose(online, !romanian) }
        views.options.setOnClickListener { showOptions() }
        views.close.setOnClickListener { close(animated = true) }
        parent.addView(sheet)
        if (previous == null) {
            sheet.slideIn()
            summarize()
        } else {
            sheet.size = previous.size
            render()
        }
    }

    fun setTopInset(inset: Int) {
        views.root.topInset = inset
    }

    /** Leaves the page to the keyboard while the user types in it. */
    fun setHidden(hidden: Boolean) {
        views.root.isInvisible = hidden
    }

    fun close(animated: Boolean) {
        if (closed) return
        closed = true
        stop()
        if (hasMarkedPage) host.findInPage("")
        val sheet = views.root
        val remove = { (sheet.parent as? ViewGroup)?.removeView(sheet) }
        if (animated && sheet.isVisible) sheet.slideOut { remove() } else remove()
        host.onSummaryClosed()
    }

    /** Closes the panel when the tab loads another page, though not when the page only changes its own address. */
    fun onTabStateChanged() {
        val loads = tab.loadStartTime != load
        load = tab.loadStartTime
        if (tab.view == null || (loads && !ArticleSummary.samePage(tab.pageUrl, page))) close(animated = true)
    }

    /** How often the page has what the panel looked for in it. */
    fun onFindResult(matches: Int) {
        if (!isLookingInPage) return
        isLookingInPage = false
        if (matches != 0) return
        Toast.makeText(activity, R.string.summary_not_in_page, Toast.LENGTH_LONG).show()
        views.root.resize(SummarySheet.Size.Half)
    }

    private fun lookInPage(text: String) {
        isLookingInPage = true
        hasMarkedPage = true
        views.root.resize(SummarySheet.Size.Header)
        host.findInPage(text)
    }

    // --- The summary ---

    private fun stop() {
        request?.cancel()
        request = null
        handler.removeCallbacks(tick)
    }

    private fun choose(online: Boolean, romanian: Boolean) {
        this.online = online
        this.romanian = romanian
        if (!tab.isIncognito) {
            val editor = preferences.edit().putInt("language", if (romanian) 0 else 1)
            // Without the key or the model, the next summary would only begin by asking for it.
            if (if (online) setup.hasKey else setup.hasModel) editor.putBoolean("online", online)
            editor.apply()
        }
        summarize()
    }

    /** Shows the summary that the tab has, or makes one if there's none or if it's to be made [again]. */
    private fun summarize(again: Boolean = false) {
        // The page can go away while a dialog of the panel is open.
        if (closed) return
        stop()
        notice = null
        openPoints.clear()
        passages = mutableListOf()
        summary = if (again) null else tab.summaries.find { it.page == page && it.romanian == romanian && (it.online != null) == online }
        views.scroll.scrollTo(0, 0)
        val key = if (online) setup.key else null
        val useDevice = Action(R.string.summary_use_device) { choose(online = false, romanian) }
        when {
            summary != null -> Unit
            online && key == null ->
                notice = Notice(string(R.string.summary_needs_key), "", listOf(
                    Action(R.string.summary_set_key) { setup.askKey { choose(online = true, romanian) } }, useDevice))
            online && !mayAskGemini ->
                notice = Notice(string(R.string.summary_incognito), "", listOf(
                    Action(R.string.summary_action) {
                        mayAskGemini = true
                        summarize()
                    }, useDevice))
            !online && !setup.hasModel ->
                notice = Notice(string(R.string.summary_needs_model), "", listOf(
                    Action(R.string.download) { setup.installModel { choose(online = false, romanian) } },
                    Action(R.string.summary_use_online) { choose(online = true, romanian) }))
            else -> {
                startedAt = SystemClock.elapsedRealtime()
                waiting = string(R.string.summary_reading)
                request = SummaryRequest(activity, SummaryService.SUMMARIZE, tab, romanian, key, ::update)
                handler.postDelayed(tick, 1000)
                // This may already tell that it failed.
                request?.start()
            }
        }
        render()
    }

    private fun update(update: SummaryRequest.Update) {
        val seconds = ((SystemClock.elapsedRealtime() - startedAt + 500) / 1000).toInt()
        when (update) {
            // If a model has written something, it stopped. That stays until another begins anew.
            is SummaryRequest.Update.Status -> waiting = update.text
            is SummaryRequest.Update.Passage -> {
                passages.add(update.text)
                waiting = string(R.string.summary_part, update.number, update.count)
            }
            is SummaryRequest.Update.Online -> {
                if (waiting != null) openPoints.clear()
                waiting = null
                summary = PageSummary(page, romanian, online = update.result, seconds = seconds)
                if (update.result.finished) finish()
            }
            is SummaryRequest.Update.Device -> {
                summary = PageSummary(page, romanian, device = PageSummary.Device(update.text, passages, update.numbers), seconds = seconds)
                finish()
            }
            is SummaryRequest.Update.Failed -> {
                stop()
                val actions = mutableListOf(Action(R.string.summary_try_again) { summarize(again = true) })
                if (update.wrongKey) actions.add(0, Action(R.string.summary_change_key) { setup.askKey { summarize() } })
                // Without the network, or with Gemini's free use spent, the model on the device can still summarize.
                else if (online && setup.hasModel) actions.add(Action(R.string.summary_use_device) { choose(online = false, romanian) })
                notice = Notice(update.reason, update.detail, actions)
                // Whoever reads the page in the meantime wouldn't know.
                if (views.root.size == SummarySheet.Size.Header) views.root.resize(SummarySheet.Size.Half)
            }
            SummaryRequest.Update.Done -> Unit
        }
        render()
    }

    private fun finish() {
        stop()
        val finished = summary ?: return
        tab.summaries = tab.summaries.filter { it.page == page && (it.romanian != romanian || (it.online != null) != online) } + finished
    }

    // --- The header ---

    private fun renderHeader() {
        val result = summary?.online
        val working = request != null
        val seconds = if (working) ((SystemClock.elapsedRealtime() - startedAt) / 1000).toInt() else summary?.seconds ?: 0
        val model = result?.model ?: if (online) null else string(R.string.summary_gemma)
        val status = when {
            !working && summary == null -> ""
            model == null -> string(R.string.summary_seconds, seconds)
            else -> string(R.string.summary_model_seconds, model, seconds)
        }
        views.status.text = status
        views.status.isVisible = status.isNotEmpty()
        views.progress.isInvisible = !working
        views.root.keepScreenOn = working
        views.language.text = if (romanian) "RO" else "EN"
        views.language.contentDescription = string(if (romanian) R.string.summary_to_english else R.string.summary_to_romanian)
    }

    private fun showOptions() {
        val actions = buildList {
            if (request == null && summary != null) add(Action(R.string.summary_again) { summarize(again = true) })
            if (online) add(Action(R.string.summary_use_device) { choose(online = false, romanian) })
            else add(Action(R.string.summary_use_online) { choose(online = true, romanian) })
            add(Action(if (setup.hasKey) R.string.summary_change_key else R.string.summary_set_key) {
                setup.askKey { choose(online = true, romanian) }
            })
            if (setup.hasKey) add(Action(R.string.summary_remove_key) { setup.removeKey() })
            if (setup.hasModelFiles) add(Action(R.string.summary_remove) { setup.removeModel() })
        }
        MaterialAlertDialogBuilder(activity)
            .setItems(actions.map { string(it.label) }.toTypedArray()) { _, which -> actions[which].run() }
            .show()
    }

    // --- The content ---

    private enum class Kind { Lead, Heading, Point, Quote, Text, Note, Actions }

    /** A view among the panel's content, which only changes when [content] does. */
    private class Row(val kind: Kind, val content: Any, val fill: (View) -> Unit)

    /** Brings the views up to date with the summary, which grows several times a second while a model writes it. */
    private fun render() {
        if (closed) return
        renderHeader()
        val rows = buildList {
            summary?.online?.let { addOnline(it) }
            summary?.device?.let { addDevice(it) }
            if (request != null) waiting?.let { add(note(it)) }
            notice?.let {
                add(text(Kind.Text, it.text))
                if (it.detail.isNotEmpty()) add(note(it.detail))
                add(actions(it, it.actions))
            }
        }
        rows.forEachIndexed { index, row ->
            val old = views.content.getChildAt(index)
            val shown = old?.tag as Row?
            if (shown?.kind == row.kind) {
                if (shown.content != row.content) row.fill(old)
                old.tag = row
            } else {
                val view = create(row.kind)
                row.fill(view)
                view.tag = row
                if (old != null) views.content.removeViewAt(index)
                views.content.addView(view, index)
            }
        }
        val extra = views.content.childCount - rows.size
        if (extra > 0) views.content.removeViews(rows.size, extra)
    }

    private fun create(kind: Kind): View = when (kind) {
        Kind.Quote -> ItemSummaryQuoteBinding.inflate(activity.layoutInflater, views.content, false).root
        Kind.Actions -> LinearLayout(activity).apply {
            layoutParams = LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT)
            setPadding(dp(8), dp(4), dp(8), dp(4))
        }
        else -> TextView(activity).apply {
            layoutParams = LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT)
            setTextAppearance(when (kind) {
                Kind.Heading -> R.style.TextAppearance_Ladybird_Emphasis
                Kind.Note -> R.style.TextAppearance_Ladybird_Muted
                else -> R.style.TextAppearance_Ladybird_Body
            })
            setLineSpacing(0f, 1.2f)
            when (kind) {
                Kind.Lead -> {
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
                    setTextIsSelectable(true)
                    setPadding(dp(20), dp(4), dp(20), dp(8))
                }
                Kind.Heading -> {
                    setTextColor(activity.getColor(R.color.accent))
                    ViewCompat.setAccessibilityHeading(this, true)
                    setPadding(dp(20), dp(14), dp(20), dp(2))
                }
                Kind.Point -> {
                    val background = TypedValue()
                    activity.theme.resolveAttribute(android.R.attr.selectableItemBackground, background, true)
                    setBackgroundResource(background.resourceId)
                    setPadding(dp(20), dp(6), dp(20), dp(6))
                }
                Kind.Text -> {
                    setTextIsSelectable(true)
                    setPadding(dp(20), dp(8), dp(20), dp(8))
                }
                else -> setPadding(dp(20), dp(6), dp(20), dp(6))
            }
        }
    }

    private fun text(kind: Kind, text: CharSequence, content: Any = text) = Row(kind, content) { (it as TextView).text = text }

    private fun note(text: String) = text(Kind.Note, text)

    /** Buttons for what can be done about [subject]. */
    private fun actions(subject: Any, actions: List<Action>) = Row(Kind.Actions, subject) { view ->
        view as LinearLayout
        view.removeAllViews()
        for (action in actions) {
            ItemSummaryActionBinding.inflate(activity.layoutInflater, view, true).root.apply {
                setText(action.label)
                setOnClickListener { action.run() }
            }
        }
    }

    private fun SpannableStringBuilder.append(text: String, vararg spans: Any) = apply {
        val start = length
        append(text)
        for (span in spans) setSpan(span, start, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    }

    private fun color(id: Int) = ForegroundColorSpan(activity.getColor(id))

    /** The figures that the article doesn't have. */
    private fun figures(numbers: List<String>) = if (numbers.isEmpty()) "" else " ⚠ " + numbers.joinToString(", ")

    private fun MutableList<Row>.addOnline(result: OnlineSummary.Result) {
        if (result.tldr.isNotEmpty()) {
            val lead = SpannableStringBuilder(result.tldr).append(figures(result.tldrNumbers), color(R.color.group_red))
            add(text(Kind.Lead, lead, content = lead.toString()))
        }
        var index = 0
        for (section in result.sections) {
            if (section.heading.isNotEmpty()) add(text(Kind.Heading, section.heading))
            for (point in section.points) {
                add(point(index, point))
                if (index in openPoints && point.match != Evidence.Match.Pending) add(quote(point, inPage = !result.fromEuropePmc))
                index++
            }
        }
        if (!result.finished) return
        // What the reader needs to know of what the summary rests on, from the browser rather than the model.
        val notes = listOfNotNull(
            if (result.preprint) string(R.string.summary_note_preprint) else null,
            if (result.fromEuropePmc) string(R.string.summary_note_europe_pmc)
                else if (result.abstractOnly) string(R.string.summary_note_abstract, result.words) else null,
            result.shortenedTo?.let { string(R.string.summary_note_shortened, it) },
        )
        for (line in notes) add(note("⚠ $line"))
        add(note(string(R.string.summary_legend)))
        add(note(string(R.string.summary_by_gemini, result.model, result.words)))
        add(actions(result, listOf(
            Action(R.string.copy) { copy(plainText(result, notes)) },
            Action(R.string.summary_again) { summarize(again = true) }
        )))
    }

    private fun mark(point: OnlineSummary.Point) = when (point.match) {
        Evidence.Match.Found -> " ✓" to R.color.group_green
        Evidence.Match.Close -> " ≈" to R.color.text_secondary
        // The figures have the same mark.
        Evidence.Match.Missing -> (if (point.numbers.isEmpty()) " ⚠" else "") to R.color.group_red
        Evidence.Match.None -> " ∗" to R.color.text_secondary
        Evidence.Match.Pending -> "" to R.color.text_secondary
    }

    private fun point(index: Int, point: OnlineSummary.Point): Row {
        val (mark, markColor) = mark(point)
        return Row(Kind.Point, listOf(index, point.text, point.match, point.numbers)) { view ->
            view as TextView
            view.text = SpannableStringBuilder(point.text).append(mark, color(markColor)).append(figures(point.numbers), color(R.color.group_red))
                .apply { setSpan(BulletSpan(dp(10), activity.getColor(R.color.accent), dp(2)), 0, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE) }
            view.setOnClickListener {
                if (!openPoints.remove(index)) openPoints.add(index)
                render()
            }
            view.isClickable = point.match != Evidence.Match.Pending
        }
    }

    private fun quote(point: OnlineSummary.Point, inPage: Boolean) = Row(Kind.Quote, point to inPage) { view ->
        val quote = ItemSummaryQuoteBinding.bind(view)
        // The article's own words, where it has them, with those of the quote among them.
        val text = SpannableStringBuilder(point.passage ?: if (point.quote.isEmpty()) "" else "“${point.quote}”")
        val start = point.excerpt?.let { text.indexOf(it) } ?: -1
        if (point.passage != null && start >= 0)
            text.setSpan(StyleSpan(Typeface.BOLD), start, start + point.excerpt!!.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        quote.quote.text = text
        quote.quote.isVisible = text.isNotEmpty()
        val warnings = listOfNotNull(
            when (point.match) {
                Evidence.Match.None -> string(R.string.summary_quote_none)
                Evidence.Match.Missing -> string(R.string.summary_quote_missing)
                else -> null
            },
            if (point.numbers.isEmpty()) null else string(R.string.summary_numbers_missing, point.numbers.joinToString(", "))
        )
        quote.warning.text = warnings.joinToString("\n")
        quote.warning.isVisible = warnings.isNotEmpty()
        quote.show.isVisible = inPage && point.excerpt != null
        quote.show.setOnClickListener { point.excerpt?.let(::lookInPage) }
    }

    private fun MutableList<Row>.addDevice(device: PageSummary.Device) {
        add(text(Kind.Text, device.text))
        if (device.numbers.isNotEmpty()) add(note("⚠ " + string(R.string.summary_numbers_missing, device.numbers.joinToString(", "))))
        add(note(string(R.string.summary_warning)))
        add(actions(device, listOf(
            Action(R.string.copy) { copy("${tab.title}\n${tab.pageUrl}\n\n${device.text}") },
            Action(R.string.summary_sources) { showPassages(device.passages) },
            Action(R.string.summary_again) { summarize(again = true) }
        )))
    }

    private fun showPassages(passages: List<String>) {
        val labels = passages.mapIndexed { i, part -> "[${i + 1}] ${part.trim().take(80)}…" }.toTypedArray()
        MaterialAlertDialogBuilder(activity).setTitle(R.string.summary_sources)
            .setItems(labels) { _, i ->
                val passage = MaterialAlertDialogBuilder(activity).setTitle(string(R.string.summary_source, i + 1))
                    .setMessage(passages[i])
                    .setPositiveButton(R.string.close, null)
                    .show()
                passage.findViewById<TextView>(android.R.id.message)?.setTextIsSelectable(true)
            }
            .setNegativeButton(R.string.close, null)
            .show()
    }

    /** The summary to paste elsewhere, with a warning at each point that the article doesn't bear out. */
    private fun plainText(result: OnlineSummary.Result, notes: List<String>) = buildString {
        append(tab.title).append('\n').append(tab.pageUrl).append("\n\n")
        append(result.tldr).append(figures(result.tldrNumbers)).append('\n')
        for (section in result.sections) {
            append('\n')
            if (section.heading.isNotEmpty()) append(section.heading).append('\n')
            for (point in section.points) {
                append("• ").append(point.text)
                if (point.match == Evidence.Match.Missing) append(mark(point).first)
                append(figures(point.numbers)).append('\n')
            }
        }
        append('\n')
        for (line in notes) append("⚠ ").append(line).append('\n')
        append(string(R.string.summary_by_gemini, result.model, result.words))
    }

    private fun copy(text: String) {
        activity.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(string(R.string.summary_title), text))
        Toast.makeText(activity, R.string.summary_copied, Toast.LENGTH_SHORT).show()
    }
}
