/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Typeface
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.text.InputType
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.BulletSpan
import android.text.style.ForegroundColorSpan
import android.text.style.StyleSpan
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams
import android.view.inputmethod.EditorInfo
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.children
import androidx.core.view.isInvisible
import androidx.core.view.isVisible
import androidx.core.widget.doAfterTextChanged
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import java.util.UUID
import org.serenityos.ladybird.OnlineSummary.asWritten
import org.serenityos.ladybird.databinding.ItemSummaryActionBinding
import org.serenityos.ladybird.databinding.ItemSummaryQuoteBinding
import org.serenityos.ladybird.databinding.ViewSummaryPanelBinding

/**
 * The summary of a tab's page in a panel over the page, which the user can leave open while reading. It opens at once,
 * and shows the summary as the model writes it. A tap on a point shows the quote that it rests on, and from there where
 * that is in the page. The user can go on to ask Gemini about the page, whose answers follow the summary in the same way.
 */
internal class SummaryPanel(private val activity: AppCompatActivity, val tab: Tab, private val host: Host) {
    interface Host {
        fun openInNewTab(url: String)

        /** Shows where the page has [text], or stops that if it's empty. */
        fun findInPage(text: String)

        /** The user begins to type in [field], or stops. Until then, the keyboard is for the panel rather than the page. */
        fun onTypingChanged(field: View, isTyping: Boolean)

        /** The panel is on its way out. */
        fun onSummaryClosed()
    }

    /** What the user has to know or do before there's a summary, or instead of one or of an answer. */
    private class Notice(val text: String, val detail: String, val actions: List<Action>)

    private class Action(val label: Int, val run: () -> Unit)

    private val preferences = activity.getSharedPreferences("summary", Context.MODE_PRIVATE)
    private val setup = SummarySetup(activity, host::openInNewTab)
    private val handler = Handler(Looper.getMainLooper())
    private val notes: PageNotes
    private var load = tab.loadStartTime

    private var online = preferences.getBoolean("online", setup.hasKey || !setup.hasModel)
    private var romanian = preferences.getInt("language", 0) == 0
    private var key: String? = null
    // What the user opens in incognito only leaves the device if they say so.
    private val mayAskGemini get() = !tab.isIncognito || notes.maySend

    private lateinit var views: ViewSummaryPanelBinding
    private var closed = false
    private var request: SummaryRequest? = null
    // The question that the request is for, or the last one was, or null if that's the summary.
    private var asking: PageQuestion? = null
    private var startedAt = 0L
    // What the request does while no model writes.
    private var waiting: String? = null
    private var passages = mutableListOf<String>()
    private var summary: PageSummary? = null
    private var notice: Notice? = null
    // Those of an answer have its question, and those of the summary null.
    private val openPoints = mutableSetOf<Pair<PageQuestion?, Int>>()
    private var isLookingInPage = false
    private var hasMarkedPage = false

    // What the service keeps the article under once it has read the page, for as long as it's bound.
    private var article = UUID.randomUUID().toString()
    private var isRead = false
    private var keepsService = false
    private val keeper = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) = Unit
        override fun onServiceDisconnected(name: ComponentName) = Unit
    }

    /** Whether the user types a question, so that a keyboard is for that. */
    var isTyping = false
        private set
    // The question that stays at the top of the panel while its answer is written below it, until the user scrolls.
    private var followed: PageQuestion? = null

    private val tick = object : Runnable {
        override fun run() {
            renderHeader()
            handler.postDelayed(this, 1000)
        }
    }

    init {
        val page = tab.pageUrl.substringBefore('#')
        notes = tab.notes?.takeIf { it.page == page } ?: PageNotes(page).also { tab.notes = it }
    }

    private fun string(id: Int, vararg values: Any) = activity.getString(id, *values)

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density).toInt()

    /** Shows the panel over what's in [parent], and again after [detach]. */
    fun attach(parent: FrameLayout, topInset: Int) {
        val previous = if (::views.isInitialized) views.root else null
        views = ViewSummaryPanelBinding.inflate(activity.layoutInflater, parent, false)
        val sheet = views.root
        ViewCompat.setAccessibilityPaneTitle(sheet, string(R.string.summary_title))
        sheet.topInset = topInset
        sheet.onDragged = ::stopTyping
        sheet.onDraggedAway = { close(animated = false) }
        views.header.setOnClickListener {
            stopTyping()
            sheet.resize(if (sheet.size == SummarySheet.Size.Header) SummarySheet.Size.Half else SummarySheet.Size.Header)
        }
        views.language.setOnClickListener { choose(online, !romanian) }
        views.options.setOnClickListener { showOptions() }
        views.close.setOnClickListener { close(animated = true) }
        setUpQuestions()
        parent.addView(sheet)
        if (previous == null) {
            sheet.slideIn()
            summarize()
        } else {
            sheet.size = previous.size
            render()
            if (isTyping) views.question.requestFocus()
        }
    }

    /** Takes the panel out of the browser's views before that makes them anew. */
    fun detach() {
        // The field loses its focus then, which isn't the user's doing.
        views.question.onFocusChangeListener = null
        (views.root.parent as? ViewGroup)?.removeView(views.root)
    }

    fun setTopInset(inset: Int) {
        views.root.topInset = inset
    }

    /** Rises above the keyboard, which covers the panel up to [inset], while the user types a question. */
    fun setBottomInset(inset: Int) {
        views.root.bottomInset = inset
    }

    /** Leaves the page to the keyboard while the user types in it. */
    fun setHidden(hidden: Boolean) {
        views.root.isInvisible = hidden
    }

    fun close(animated: Boolean) {
        if (closed) return
        closed = true
        stop()
        stopTyping()
        if (keepsService) runCatching { activity.unbindService(keeper) }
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
        if (tab.view == null || (loads && !ArticleSummary.samePage(tab.pageUrl, notes.page))) close(animated = true)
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
        stopTyping()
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
        val made = if (again) null else notes.summaries.find { it.romanian == romanian && (it.online != null) == online }
        // An answer can go on while the user turns to another of Gemini's summaries.
        if (asking == null || made?.online == null) stop()
        if (request == null) asking = null
        if (again) {
            // The page may show more by now.
            article = UUID.randomUUID().toString()
            isRead = false
        }
        summary = made
        notice = null
        openPoints.removeAll { it.first == null }
        passages = mutableListOf()
        followed = null
        views.content.minimumHeight = 0
        views.scroll.scrollTo(0, 0)
        key = if (online) setup.key else null
        val useDevice = Action(R.string.summary_use_device) { choose(online = false, romanian) }
        when {
            made != null -> Unit
            online && key == null ->
                notice = Notice(string(R.string.summary_needs_key), "", listOf(
                    Action(R.string.summary_set_key) { setup.askKey { choose(online = true, romanian) } }, useDevice))
            online && !mayAskGemini ->
                notice = Notice(string(R.string.summary_incognito), "", listOf(
                    Action(R.string.summary_action) {
                        notes.maySend = true
                        summarize()
                    }, useDevice))
            !online && !setup.hasModel ->
                notice = Notice(string(R.string.summary_needs_model), "", listOf(
                    Action(R.string.download) { setup.installModel { choose(online = false, romanian) } },
                    Action(R.string.summary_use_online) { choose(online = true, romanian) }))
            else -> start(null)
        }
        askNext()
        render()
    }

    /** Has the service answer [question], or make the summary without one. */
    private fun start(question: PageQuestion?) {
        asking = question
        startedAt = SystemClock.elapsedRealtime()
        waiting = ""
        if (key != null && !keepsService) {
            // Even a service that couldn't be bound counts as bound.
            keepsService = true
            activity.bindService(Intent(activity, SummaryService::class.java), keeper, Context.BIND_AUTO_CREATE)
        }
        request = SummaryRequest(
            activity, SummaryService.SUMMARIZE,
            SummaryRequest.Subject(tab, romanian, key, article, isRead && key != null, question?.let(::inConversation)),
            ::update
        )
        handler.postDelayed(tick, 1000)
        // This may already tell that it failed.
        request?.start()
    }

    private fun update(update: SummaryRequest.Update) {
        val question = asking
        val seconds = ((SystemClock.elapsedRealtime() - startedAt + 500) / 1000).toInt()
        when (update) {
            // If a model has written something, it stopped. That stays until another begins anew.
            is SummaryRequest.Update.Status -> waiting = update.text
            is SummaryRequest.Update.Passage -> {
                passages.add(update.text)
                waiting = string(R.string.summary_part, update.number, update.count)
            }
            is SummaryRequest.Update.Online -> {
                isRead = true
                if (waiting != null) openPoints.removeAll { it.first === question }
                waiting = null
                if (question != null) {
                    question.answer = update.result
                    question.seconds = seconds
                    if (update.result.finished) stop()
                } else {
                    val written = PageSummary(romanian, online = update.result, seconds = seconds)
                    if (update.result.finished) finish(written) else summary = written
                }
            }
            is SummaryRequest.Update.Device -> {
                val written = PageSummary.Device(update.text, passages, update.numbers)
                finish(PageSummary(romanian, device = written, seconds = seconds))
            }
            is SummaryRequest.Update.Failed -> {
                stop()
                if (question != null) question.failure = update else notice = summaryFailed(update)
                // Whoever reads the page in the meantime wouldn't know.
                if (views.root.size == SummarySheet.Size.Header) views.root.resize(SummarySheet.Size.Half)
            }
            SummaryRequest.Update.Done -> Unit
        }
        askNext()
        render()
    }

    private fun finish(written: PageSummary) {
        stop()
        summary = written
        notes.summaries = notes.summaries.filter { it.romanian != romanian || (it.online != null) != online } + written
    }

    private fun summaryFailed(failure: SummaryRequest.Update.Failed): Notice {
        val actions = mutableListOf(Action(R.string.summary_try_again) { summarize(again = true) })
        if (failure.wrongKey) actions.add(0, Action(R.string.summary_change_key) { setup.askKey { summarize() } })
        // Without the network, or with Gemini's free use spent, the model on the device can still summarize.
        else if (online && setup.hasModel) actions.add(Action(R.string.summary_use_device) { choose(online = false, romanian) })
        return Notice(failure.reason, failure.detail, actions)
    }

    // --- Questions ---

    /** The model on the device would take minutes to answer. */
    private val canAsk get() = online && key != null && mayAskGemini

    @SuppressLint("ClickableViewAccessibility")
    private fun setUpQuestions() {
        val field = views.question
        // A long question has several lines, but the keyboard's Enter key sends it.
        field.setRawInputType(InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES)
        if (tab.isIncognito) field.imeOptions = field.imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        field.doAfterTextChanged { text ->
            notes.draft = text.toString()
            views.send.isEnabled = notes.draft.isNotBlank()
            views.send.alpha = if (views.send.isEnabled) 1f else 0.4f
        }
        field.setText(notes.draft)
        field.setSelection(field.length())
        field.setOnFocusChangeListener { _, hasFocus ->
            isTyping = hasFocus
            host.onTypingChanged(field, hasFocus)
        }
        field.setOnEditorActionListener { _, action, enter ->
            val isSent = action == EditorInfo.IME_ACTION_SEND || enter?.action == KeyEvent.ACTION_DOWN
            if (isSent) ask()
            isSent
        }
        views.send.setOnClickListener { ask() }
        views.scroll.addOnLayoutChangeListener { scroll, _, _, _, _, _, _, _, _ -> scroll.post(::follow) }
        views.scroll.setOnTouchListener { _, _ ->
            followed = null
            false
        }
    }

    private fun stopTyping() {
        if (!isTyping) return
        views.question.clearFocus()
        // Without a touch screen, the focus would go to the first view that takes it.
        views.root.rootView.findViewById<View>(R.id.root)?.requestFocus()
    }

    private fun ask() {
        val question = PageQuestion(views.question.text.trim().toString())
        if (question.text.isEmpty()) return
        notes.questions.add(question)
        views.question.setText("")
        stopTyping()
        followed = question
        askNext()
        render()
    }

    /** Asks the first question that has no answer yet, once the summary or the answer before it is there. */
    private fun askNext() {
        if (request == null && canAsk) notes.questions.firstOrNull { it.isOpen }?.let(::start)
    }

    private fun askAgain(question: PageQuestion) {
        if (closed) return
        key = setup.key
        if (key == null) return setup.askKey { askAgain(question) }
        question.failure = null
        followed = question
        askNext()
        render()
    }

    /** A question with what it may refer to: the summary, and as many of the answers before it as fit in a message. */
    private fun inConversation(question: PageQuestion): OnlineSummary.Question {
        var room = CONVERSATION_CHARS
        val earlier = notes.questions.takeWhile { it !== question }
            .mapNotNull { asked -> asked.answer?.takeIf { it.finished }?.let { asked.text to it.asWritten() } }
            .takeLastWhile { (asked, answer) ->
                room -= asked.length + answer.length
                room >= 0
            }
        return OnlineSummary.Question(question.text, summary?.online?.asWritten(), earlier)
    }

    /** Scrolls to the question that's followed, and has the room for that below it. */
    private fun follow() {
        val question = followed ?: return
        val top = (views.content.children.find { (it.tag as Row).content === question } ?: return).top - dp(8)
        val least = top + views.scroll.height
        // The layout comes back here with that.
        if (views.content.minimumHeight != least) views.content.minimumHeight = least
        else if (views.scroll.scrollY != top) views.scroll.smoothScrollTo(0, top)
    }

    // --- The header ---

    private fun renderHeader() {
        val working = request != null
        val question = asking
        val result = if (question != null) question.answer else summary?.online
        val seconds = when {
            working -> ((SystemClock.elapsedRealtime() - startedAt) / 1000).toInt()
            question != null -> question.seconds
            else -> summary?.seconds ?: 0
        }
        val model = result?.model ?: if (online) null else string(R.string.summary_gemma)
        val status = when {
            !working && result == null && summary?.device == null -> ""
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
            if (setup.hasKey) add(Action(R.string.summary_remove_key) {
                setup.removeKey()
                if (online) summarize()
            })
            if (setup.hasModelFiles) add(Action(R.string.summary_remove) { setup.removeModel() })
        }
        MaterialAlertDialogBuilder(activity)
            .setItems(actions.map { string(it.label) }.toTypedArray()) { _, which -> actions[which].run() }
            .show()
    }

    // --- The content ---

    private enum class Kind { Lead, Heading, Point, Quote, Question, Text, Note, Actions }

    /** A view among the panel's content, which only changes when [content] does. */
    private class Row(val kind: Kind, val content: Any, val fill: (View) -> Unit)

    /** Brings the views up to date with the summary and the answers, which grow several times a second as they're written. */
    private fun render() {
        if (closed) return
        renderHeader()
        if (!canAsk) stopTyping()
        views.ask.isVisible = canAsk
        val rows = buildList {
            summary?.online?.let { addOnline(it) }
            summary?.device?.let { addDevice(it) }
            if (request != null && asking == null) addWaiting()
            notice?.let { addNotice(it, subject = it) }
            if (online) for (question in notes.questions) addQuestion(question)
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
                Kind.Question -> {
                    setBackgroundResource(R.drawable.bg_summary_question)
                    setTextIsSelectable(true)
                    ViewCompat.setAccessibilityHeading(this, true)
                    setPadding(dp(14), dp(8), dp(14), dp(8))
                    layoutParams = LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT).apply {
                        gravity = Gravity.END
                        topMargin = dp(16)
                        bottomMargin = dp(6)
                        marginStart = dp(56)
                        marginEnd = dp(20)
                    }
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

    private fun MutableList<Row>.addWaiting() {
        waiting?.takeIf { it.isNotEmpty() }?.let { add(note(it)) }
    }

    private fun MutableList<Row>.addNotice(notice: Notice, subject: Any) {
        add(text(Kind.Text, notice.text))
        if (notice.detail.isNotEmpty()) add(note(notice.detail))
        add(actions(subject, notice.actions))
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
        addSections(result, null)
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
            Action(R.string.copy) { copy(plainText(result, notes), R.string.summary_copied) },
            Action(R.string.summary_again) { summarize(again = true) }
        )))
    }

    private fun MutableList<Row>.addQuestion(question: PageQuestion) {
        add(text(Kind.Question, question.text, content = question))
        val answer = question.answer
        if (answer != null) addSections(answer, question)
        val failure = question.failure
        when {
            request != null && question === asking -> addWaiting()
            failure != null -> {
                val actions = mutableListOf(Action(R.string.summary_try_again) { askAgain(question) })
                if (failure.wrongKey) actions.add(0, Action(R.string.summary_change_key) { setup.askKey { askAgain(question) } })
                addNotice(Notice(failure.reason, failure.detail, actions), failure)
            }
            answer?.finished == true -> {
                answer.shortenedTo?.let { add(note("⚠ " + string(R.string.summary_note_shortened, it))) }
                val copy = Action(R.string.copy) { copy(plainText(question, answer), R.string.summary_answer_copied) }
                add(actions(answer, listOf(copy)))
            }
            request != null -> add(note(string(R.string.summary_question_waits)))
        }
    }

    /** What a model wrote as the answer to [question], or as the summary without one. */
    private fun MutableList<Row>.addSections(result: OnlineSummary.Result, question: PageQuestion?) {
        var index = 0
        for (section in result.sections) {
            if (section.heading.isNotEmpty()) add(text(Kind.Heading, section.heading))
            for (point in section.points) {
                val place = question to index++
                add(point(place, point))
                if (place in openPoints && point.match != Evidence.Match.Pending)
                    add(quote(point, inPage = !result.fromEuropePmc))
            }
        }
    }

    private fun mark(point: OnlineSummary.Point) = when (point.match) {
        Evidence.Match.Found -> " ✓" to R.color.group_green
        Evidence.Match.Close -> " ≈" to R.color.text_secondary
        // The figures have the same mark.
        Evidence.Match.Missing -> (if (point.numbers.isEmpty()) " ⚠" else "") to R.color.group_red
        Evidence.Match.None -> " ∗" to R.color.text_secondary
        Evidence.Match.Pending -> "" to R.color.text_secondary
    }

    private fun point(place: Pair<PageQuestion?, Int>, point: OnlineSummary.Point): Row {
        val (mark, markColor) = mark(point)
        return Row(Kind.Point, listOf(place, point.text, point.match, point.numbers, point.listed)) { view ->
            view as TextView
            val text = SpannableStringBuilder(point.text)
                .append(mark, color(markColor))
                .append(figures(point.numbers), color(R.color.group_red))
            if (point.listed) text.setSpan(
                BulletSpan(dp(10), activity.getColor(R.color.accent), dp(2)), 0, text.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            view.text = text
            view.setOnClickListener {
                if (!openPoints.remove(place)) openPoints.add(place)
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
            Action(R.string.copy) { copy("${tab.title}\n${tab.pageUrl}\n\n${device.text}", R.string.summary_copied) },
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
        appendSections(result)
        append('\n')
        for (line in notes) append("⚠ ").append(line).append('\n')
        append(string(R.string.summary_by_gemini, result.model, result.words))
    }

    private fun plainText(question: PageQuestion, answer: OnlineSummary.Result) = buildString {
        append(tab.title).append('\n').append(tab.pageUrl).append("\n\n")
        append(question.text).append('\n')
        appendSections(answer)
        append('\n')
        append(string(R.string.summary_answered_by, answer.model, answer.words))
    }

    private fun StringBuilder.appendSections(result: OnlineSummary.Result) {
        for (section in result.sections) {
            append('\n')
            if (section.heading.isNotEmpty()) append(section.heading).append('\n')
            for (point in section.points) {
                if (point.listed) append("• ")
                append(point.text)
                if (point.match == Evidence.Match.Missing) append(mark(point).first)
                append(figures(point.numbers)).append('\n')
            }
        }
    }

    private fun copy(text: String, message: Int) {
        activity.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(string(R.string.summary_title), text))
        Toast.makeText(activity, message, Toast.LENGTH_SHORT).show()
    }

    private companion object {
        // Of earlier questions and answers, for a Binder transaction to hold with the summary.
        const val CONVERSATION_CHARS = 20_000
    }
}
