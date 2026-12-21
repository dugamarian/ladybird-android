/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Dialog
import android.app.NotificationManager
import android.content.Context
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.graphics.Paint
import android.graphics.drawable.GradientDrawable
import android.icu.text.DateFormat
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.TextWatcher
import android.view.Gravity
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.view.ViewTreeObserver
import android.widget.EditText
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.PopupMenu
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.isVisible
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.chip.Chip
import com.google.android.material.chip.ChipGroup
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.progressindicator.LinearProgressIndicator
import java.time.LocalDate
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors

/**
 * The downloads, on a page that fills the screen, after Chrome's: a search field, chips that pick a kind of file, and the
 * downloads by the day they started, in rounded groups. Each has its name, what it's up to and its size, a bar while it
 * downloads, and buttons and a menu for what can be done with it: open, share, pause, resume, cancel, retry or delete
 * it. A file that was deleted elsewhere, such as in the Files app, is crossed out. A card offers notifications of
 * finished downloads while the app can't post them.
 */
class DownloadsPage(
    private val activity: Activity,
    isNight: Boolean,
    private val host: Host,
    initial: State,
) {
    /** What the page does through the activity. */
    interface Host {
        fun menuDialog(): MaterialAlertDialogBuilder
        fun open(entry: Downloads.Entry)
        fun share(entry: Downloads.Entry)
        fun copyLink(url: String)
        fun downloadAgain(url: String, isPrivate: Boolean)
        /** Asks Android to let the app post notifications, then calls [then]. */
        fun askToNotify(then: () -> Unit)
        fun openNotificationSettings()
        fun showSettings()
    }

    /** What the page shows, which it keeps when it's made again, such as after a change of the colors. */
    data class State(val query: String = "", val kind: DownloadKinds.Kind? = null)

    private sealed class Row {
        abstract val key: String

        object NotifyCard : Row() {
            override val key = "notify"
        }

        class Header(val text: String) : Row() {
            override val key = "day $text"
        }

        /** A download that isn't in the Downloads folder yet, or a file that is. */
        class Item(val time: Long, val download: DownloadCenter.Download?, val entry: Downloads.Entry?) : Row() {
            var isFirst = false
            var isLast = false
            override val key = if (download != null) "hub ${download.id}" else "file ${entry?.id} ${entry?.contentUri} ${entry?.started} ${entry?.fileName}"
            val fileName get() = download?.fileName ?: entry!!.fileName
            val url get() = download?.url ?: entry!!.url
            val kind get() = DownloadKinds.kindOf(fileName, entry?.mimeType.orEmpty())
        }

        class Empty(val text: String) : Row() {
            override val key = "empty"
        }

        object Footer : Row() {
            override val key = "footer"
        }
    }

    /** How a row of a download looks and what it does. A [progress] below 0 is a bar that doesn't know how far it is. */
    private class Look(
        val icon: Int,
        val subtitle: String,
        val progress: Float? = null,
        val isMissing: Boolean = false,
        val primary: Action? = null,
        val secondary: Action? = null,
        val onTap: (() -> Unit)? = null,
    )

    private class Action(val icon: Int, val description: String, val perform: (View) -> Unit)

    val dialog = Dialog(activity, R.style.Theme_Ladybird_FullScreenDialog)
    var state = initial
        private set

    private val adapter = RowsAdapter()
    private val chips: ChipGroup
    private val chipViews = LinkedHashMap<DownloadKinds.Kind?, Chip>()
    private val chipsScroll: View
    private val deleteAll: View
    private val handler = Handler(Looper.getMainLooper())
    /** Asks other apps whether the files are still there, which can take a while. */
    private val inspector = Executors.newSingleThreadExecutor { Thread(it, "Downloads page").apply { isDaemon = true } }
    /** What there is of each file in the Downloads folder, once known: null where it's gone. */
    private var statuses: Map<Downloads.Entry, Downloads.Status?> = emptyMap()
    private var isInspecting = false
    private var refreshPending = false
    private var isClosed = false
    private var notificationsOff = false
    private val prefs = activity.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
    private val listener: () -> Unit = { scheduleRefresh() }
    // The user may have deleted files in another app, or let the app post notifications in Android's settings.
    private val focusListener = ViewTreeObserver.OnWindowFocusChangeListener { hasFocus ->
        if (hasFocus && !isClosed) {
            updateNotificationsOff()
            inspect()
            refresh()
        }
    }

    init {
        dialog.setContentView(R.layout.dialog_downloads)
        dialog.window?.let {
            WindowCompat.setDecorFitsSystemWindows(it, false)
            WindowCompat.getInsetsController(it, it.decorView).apply {
                isAppearanceLightStatusBars = !isNight
                isAppearanceLightNavigationBars = !isNight
            }
        }
        ViewCompat.setOnApplyWindowInsetsListener(dialog.findViewById(R.id.downloads_root)) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.ime())
            v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            WindowInsetsCompat.CONSUMED
        }
        dialog.findViewById<View>(R.id.downloads_close).setOnClickListener { dialog.dismiss() }
        deleteAll = dialog.findViewById(R.id.downloads_delete_all)
        deleteAll.setOnClickListener { confirmDeleteAll() }

        val search = dialog.findViewById<EditText>(R.id.downloads_search)
        search.setText(state.query)
        search.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                state = state.copy(query = s?.toString().orEmpty())
                refresh()
            }
        })

        chipsScroll = dialog.findViewById(R.id.downloads_chips_scroll)
        chips = dialog.findViewById(R.id.downloads_chips)
        setUpChips()

        dialog.findViewById<RecyclerView>(R.id.downloads_list).apply {
            layoutManager = LinearLayoutManager(activity)
            adapter = this@DownloadsPage.adapter
            // Rows change as downloads go on, which would otherwise flash.
            itemAnimator = null
        }

        DownloadCenter.addListener(listener)
        dialog.window?.decorView?.viewTreeObserver?.addOnWindowFocusChangeListener(focusListener)
        updateNotificationsOff()
        refresh()
        inspect()
    }

    /** The page closed: it stops following the downloads. */
    fun closed() {
        isClosed = true
        DownloadCenter.removeListener(listener)
        dialog.window?.decorView?.viewTreeObserver?.takeIf { it.isAlive }?.removeOnWindowFocusChangeListener(focusListener)
        handler.removeCallbacksAndMessages(null)
        inspector.shutdown()
    }

    private fun getString(id: Int) = activity.getString(id)

    private fun getString(id: Int, vararg args: Any) = activity.getString(id, *args)

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density).toInt()

    // --- What the page lists ---

    private fun scheduleRefresh() {
        if (refreshPending || isClosed)
            return
        refreshPending = true
        handler.postDelayed({
            refreshPending = false
            if (!isClosed)
                refresh()
        }, REFRESH_DELAY_MS)
    }

    @SuppressLint("NotifyDataSetChanged")
    private fun refresh() {
        adapter.rows = rows()
        adapter.notifyDataSetChanged()
    }

    private fun rows(): List<Row> {
        val pending = DownloadCenter.pending.map { Row.Item(it.state.createdMillis, it, null) }
        val saved = DownloadCenter.downloads.entries.map { Row.Item(it.started, null, it) }
        val all = (pending + saved).sortedByDescending { it.time }
        showChips(all.map { it.kind }.toSet(), all.isNotEmpty())
        deleteAll.isVisible = all.isNotEmpty()

        val shown = all.filter { (state.kind == null || it.kind == state.kind) && DownloadKinds.matches(state.query, it.fileName, it.url) }
        val rows = mutableListOf<Row>()
        if (notificationsOff && !prefs.getBoolean(KEY_NOTIFY_CARD_DISMISSED, false))
            rows.add(Row.NotifyCard)
        if (shown.isEmpty()) {
            rows.add(Row.Empty(getString(if (all.isEmpty()) R.string.downloads_empty else R.string.downloads_no_match)))
        } else {
            val today = LocalDate.now()
            var day: LocalDate? = null
            var group = mutableListOf<Row.Item>()
            for (item in shown) {
                val itemDay = DownloadKinds.dayOf(item.time)
                if (itemDay != day) {
                    group.lastOrNull()?.isLast = true
                    day = itemDay
                    group = mutableListOf()
                    rows.add(Row.Header(dayTitle(itemDay, today, item.time)))
                }
                item.isFirst = group.isEmpty()
                group.add(item)
                rows.add(item)
            }
            group.lastOrNull()?.isLast = true
        }
        rows.add(Row.Footer)
        return rows
    }

    /** "Today – Monday, 21 December", "Yesterday – Sunday, 20 December", or the date alone, with its year if it's another. */
    private fun dayTitle(day: LocalDate, today: LocalDate, millis: Long): String {
        val locale = Locale.getDefault()
        val skeleton = if (day.year == today.year) "EEEEdMMMM" else "EEEEdMMMMy"
        val date = DateFormat.getInstanceForSkeleton(skeleton, locale).format(Date(millis))
        return when (day) {
            today -> getString(R.string.downloads_today, date)
            today.minusDays(1) -> getString(R.string.downloads_yesterday, date)
            else -> date.replaceFirstChar { it.titlecase(locale) }
        }
    }

    /** Has Android say whether the files are still there, and the state of DownloadManager's downloads from before. */
    private fun inspect() {
        if (isInspecting || isClosed)
            return
        isInspecting = true
        val downloads = DownloadCenter.downloads
        val entries = downloads.entries.toList()
        inspector.execute {
            val found = downloads.inspect(entries)
            handler.post {
                isInspecting = false
                if (isClosed)
                    return@post
                statuses = found
                refresh()
                // DownloadManager doesn't tell of the downloads that it still works on.
                if (found.values.any { it != null && it.state != Downloads.State.Done && it.state != Downloads.State.Failed })
                    handler.postDelayed({ inspect() }, LEGACY_REFRESH_MS)
            }
        }
    }

    // --- Chips ---

    private fun setUpChips() {
        val inflater = LayoutInflater.from(activity)
        for (kind in listOf<DownloadKinds.Kind?>(null) + DownloadKinds.Kind.entries) {
            val chip = inflater.inflate(R.layout.item_download_chip, chips, false) as Chip
            chip.id = View.generateViewId()
            chip.text = getString(labelOf(kind))
            val icon = kind?.let { iconOf(it) }
            if (icon != null)
                chip.setChipIconResource(icon)
            else
                chip.isChipIconVisible = false
            chips.addView(chip)
            chipViews[kind] = chip
        }
        chips.check(chipViews.getValue(state.kind).id)
        chips.setOnCheckedStateChangeListener { _, checkedIds ->
            val kind = chipViews.entries.find { it.value.id == checkedIds.firstOrNull() }?.key
            if (kind != state.kind) {
                state = state.copy(kind = kind)
                refresh()
            }
        }
    }

    /** Shows the chips of the kinds there are files of, and the one chosen, if there are any files. */
    private fun showChips(kinds: Set<DownloadKinds.Kind>, anyFiles: Boolean) {
        chipsScroll.isVisible = anyFiles
        for ((kind, chip) in chipViews)
            chip.isVisible = kind == null || kind == state.kind || kind in kinds
    }

    private fun labelOf(kind: DownloadKinds.Kind?) = when (kind) {
        null -> R.string.downloads_filter_all
        DownloadKinds.Kind.Video -> R.string.downloads_filter_videos
        DownloadKinds.Kind.Audio -> R.string.downloads_filter_audio
        DownloadKinds.Kind.Image -> R.string.downloads_filter_images
        DownloadKinds.Kind.Page -> R.string.downloads_filter_pages
        DownloadKinds.Kind.Document -> R.string.downloads_filter_documents
        DownloadKinds.Kind.Other -> R.string.downloads_filter_other
    }

    private fun iconOf(kind: DownloadKinds.Kind) = when (kind) {
        DownloadKinds.Kind.Video -> R.drawable.ic_video
        DownloadKinds.Kind.Audio -> R.drawable.ic_audio
        DownloadKinds.Kind.Image -> R.drawable.ic_image
        DownloadKinds.Kind.Page -> R.drawable.ic_public
        DownloadKinds.Kind.Document -> R.drawable.ic_description
        DownloadKinds.Kind.Other -> R.drawable.ic_file
    }

    // --- How each download looks, and what can be done with it ---

    private fun lookOf(item: Row.Item): Look = item.download?.let { lookOf(it, iconOf(item.kind)) } ?: lookOf(item.entry!!, iconOf(item.kind))

    private fun lookOf(download: DownloadCenter.Download, icon: Int): Look {
        val state = download.state
        val cancelAction = Action(R.drawable.ic_close, getString(android.R.string.cancel)) { DownloadCenter.cancel(download) }
        val retryAction = Action(R.drawable.ic_refresh, getString(R.string.retry)) { tryAgain(download) }
        val fraction = DownloadKinds.fractionDone(state.downloadedBytes, state.totalBytes)
        return when (download.phase) {
            DownloadCenter.Phase.Saving -> Look(icon, getString(R.string.download_state_saving), progress = -1f)
            DownloadCenter.Phase.Asking -> Look(icon, getString(R.string.download_state_asking), secondary = cancelAction,
                onTap = { tryAgain(download) })
            DownloadCenter.Phase.NotSaved -> Look(icon, getString(R.string.download_not_saved, download.saveError.orEmpty()),
                primary = retryAction, secondary = more(download), onTap = { tryAgain(download) })
            DownloadCenter.Phase.Hub -> when (state.status) {
                DownloadCenter.STATUS_IN_PROGRESS -> Look(icon,
                    DownloadText.progress(activity, state.downloadedBytes, state.totalBytes, state.bytesPerSecond),
                    progress = fraction ?: -1f,
                    primary = if (state.canResume) Action(R.drawable.ic_pause, getString(R.string.pause)) { DownloadCenter.pause(download) } else null,
                    secondary = cancelAction)
                DownloadCenter.STATUS_PAUSED -> {
                    val resume = Action(R.drawable.ic_play_arrow, getString(R.string.resume)) { DownloadCenter.resume(download) }
                    val text = state.error?.let { getString(R.string.download_state_paused_error, it) }
                        ?: getString(R.string.download_state_paused, DownloadText.progress(activity, state.downloadedBytes, state.totalBytes, -1))
                    Look(icon, text, progress = fraction ?: 0f, primary = resume, secondary = cancelAction, onTap = { DownloadCenter.resume(download) })
                }
                DownloadCenter.STATUS_FAILED, DownloadCenter.STATUS_CANCELED -> {
                    val canRetry = state.canRetry || isWebAddress(download.url)
                    val source = DownloadText.source(activity, download.url)
                    val text = if (state.status == DownloadCenter.STATUS_FAILED)
                        failedText(state.error?.ifEmpty { null } ?: source)
                    else
                        listOfNotNull(getString(R.string.download_state_canceled), source).joinToString(" · ")
                    val onTap: (() -> Unit)? = if (canRetry) { { tryAgain(download) } } else null
                    Look(icon, text, primary = retryAction.takeIf { canRetry }, secondary = more(download), onTap = onTap)
                }
                // The app takes the file over at once.
                else -> Look(icon, getString(R.string.download_state_saving), progress = -1f)
            }
        }
    }

    private fun tryAgain(download: DownloadCenter.Download) =
        DownloadCenter.retry(download) { url, isPrivate -> host.downloadAgain(url, isPrivate) }

    /** "Failed · why", or "Download failed" where nothing says why. */
    private fun failedText(why: String?) =
        if (why.isNullOrEmpty()) getString(R.string.download_failed_notification) else getString(R.string.download_state_failed, why)

    private fun lookOf(entry: Downloads.Entry, icon: Int): Look {
        val isKnown = entry in statuses
        val status = if (isKnown) statuses[entry] else Downloads.Status(Downloads.State.Done, entry.size, entry.size)
        if (status == null) {
            val text = listOfNotNull(getString(R.string.download_state_missing), DownloadText.source(activity, entry.url)).joinToString(" · ")
            return Look(R.drawable.ic_file_missing, text, isMissing = true, secondary = more(entry, isMissing = true))
        }
        val size = if (entry.size >= 0) entry.size else status.totalBytes
        return when (status.state) {
            Downloads.State.Done -> Look(icon, DownloadText.doneSummary(activity, size, entry.url), secondary = more(entry, isMissing = false),
                onTap = { host.open(entry) })
            // DownloadManager's downloads from before, which it may still work on.
            Downloads.State.Running -> Look(icon, DownloadText.progress(activity, status.bytesSoFar, status.totalBytes, -1),
                progress = DownloadKinds.fractionDone(status.bytesSoFar, status.totalBytes) ?: -1f, secondary = more(entry, isMissing = false))
            Downloads.State.Pending -> Look(icon, getString(R.string.download_state_waiting), progress = -1f, secondary = more(entry, isMissing = false))
            Downloads.State.Paused -> Look(icon, getString(R.string.download_state_paused, DownloadText.size(activity, status.bytesSoFar)),
                progress = DownloadKinds.fractionDone(status.bytesSoFar, status.totalBytes) ?: 0f, secondary = more(entry, isMissing = false))
            Downloads.State.Failed -> Look(icon, failedText(DownloadText.source(activity, entry.url)), secondary = more(entry, isMissing = false))
        }
    }

    /** The menu of a download that isn't in the Downloads folder. */
    private fun more(download: DownloadCenter.Download) = Action(R.drawable.ic_more_vert, getString(R.string.more_options)) { anchor ->
        val items = mutableListOf<Pair<String, () -> Unit>>()
        if (isWebAddress(download.url))
            items.add(getString(R.string.copy_link) to { host.copyLink(download.url) })
        // A file that's done but not saved is deleted with it.
        val remove = if (download.phase == DownloadCenter.Phase.NotSaved) R.string.delete else R.string.remove_from_list
        items.add(getString(remove) to {
            DownloadCenter.remove(download)
            refresh()
        })
        showMenu(anchor, items)
    }

    /** The menu of a file in the Downloads folder, or of one that was there. */
    private fun more(entry: Downloads.Entry, isMissing: Boolean) = Action(R.drawable.ic_more_vert, getString(R.string.more_options)) { anchor ->
        val items = mutableListOf<Pair<String, () -> Unit>>()
        val isWebAddress = isWebAddress(entry.url)
        if (isMissing) {
            if (isWebAddress)
                items.add(getString(R.string.download_again) to { host.downloadAgain(entry.url, entry.isPrivate) })
        } else {
            items.add(getString(R.string.action_open) to { host.open(entry) })
            items.add(getString(R.string.share) to { host.share(entry) })
        }
        if (isWebAddress)
            items.add(getString(R.string.copy_link) to { host.copyLink(entry.url) })
        if (isMissing) {
            items.add(getString(R.string.remove_from_list) to {
                DownloadCenter.delete(entry)
                refresh()
            })
        } else {
            items.add(getString(R.string.delete) to { confirmDelete(entry) })
        }
        showMenu(anchor, items)
    }

    private fun showMenu(anchor: View, items: List<Pair<String, () -> Unit>>) {
        val popup = PopupMenu(activity, anchor, Gravity.END)
        items.forEachIndexed { index, (label, _) -> popup.menu.add(0, index, index, label) }
        popup.setOnMenuItemClickListener {
            items[it.itemId].second()
            true
        }
        popup.show()
    }

    private fun confirmDelete(entry: Downloads.Entry) {
        host.menuDialog()
            .setTitle(getString(R.string.delete_file_title, entry.fileName))
            .setMessage(getString(R.string.file_will_be_removed))
            .setPositiveButton(getString(R.string.delete)) { _, _ ->
                DownloadCenter.delete(entry)
                refresh()
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    /** Deletes every download, files and all, once the user confirms. */
    private fun confirmDeleteAll() {
        val count = DownloadCenter.downloads.entries.size + DownloadCenter.pending.size
        if (count == 0)
            return
        host.menuDialog()
            .setTitle(if (count == 1) getString(R.string.delete_one_download) else getString(R.string.delete_all_downloads, count))
            .setMessage(getString(R.string.delete_all_downloads_message))
            .setPositiveButton(getString(R.string.delete_all)) { _, _ ->
                DownloadCenter.deleteAll()
                refresh()
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun isWebAddress(url: String) = url.startsWith("http://", ignoreCase = true) || url.startsWith("https://", ignoreCase = true)

    // --- Notifications ---

    private fun updateNotificationsOff() {
        notificationsOff = !activity.getSystemService(NotificationManager::class.java).areNotificationsEnabled()
    }

    private fun turnOnNotifications() {
        val mayAsk = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        if (!mayAsk) {
            // The user turned them off in Android's settings, which is where they're turned on again.
            host.openNotificationSettings()
            return
        }
        host.askToNotify {
            updateNotificationsOff()
            refresh()
        }
    }

    // --- Rows ---

    private inner class RowsAdapter : RecyclerView.Adapter<RecyclerView.ViewHolder>() {
        var rows = listOf<Row>()
        private val ids = HashMap<String, Long>()

        init {
            setHasStableIds(true)
        }

        override fun getItemCount() = rows.size

        override fun getItemId(position: Int) = ids.getOrPut(rows[position].key) { ids.size.toLong() }

        override fun getItemViewType(position: Int) = when (rows[position]) {
            is Row.NotifyCard -> VIEW_NOTIFY
            is Row.Header -> VIEW_HEADER
            is Row.Item -> VIEW_ITEM
            is Row.Empty -> VIEW_EMPTY
            is Row.Footer -> VIEW_FOOTER
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
            val inflater = LayoutInflater.from(parent.context)
            val view = when (viewType) {
                VIEW_NOTIFY -> inflater.inflate(R.layout.item_download_notify, parent, false).apply {
                    findViewById<View>(R.id.downloads_notify_yes).setOnClickListener { turnOnNotifications() }
                    findViewById<View>(R.id.downloads_notify_later).setOnClickListener {
                        prefs.edit().putBoolean(KEY_NOTIFY_CARD_DISMISSED, true).apply()
                        refresh()
                    }
                }
                VIEW_HEADER -> TextView(parent.context).apply {
                    setTextAppearance(R.style.TextAppearance_Ladybird_Emphasis)
                    setPadding(dp(20), dp(24), dp(20), dp(10))
                }
                VIEW_ITEM -> inflater.inflate(R.layout.item_download, parent, false).apply { clipToOutline = true }
                VIEW_EMPTY -> TextView(parent.context).apply {
                    setTextAppearance(R.style.TextAppearance_Ladybird_Muted)
                    textSize = 15f
                    gravity = Gravity.CENTER
                    setPadding(dp(48), dp(48), dp(48), dp(48))
                }
                else -> inflater.inflate(R.layout.item_download_footer, parent, false).apply {
                    findViewById<View>(R.id.downloads_settings).setOnClickListener { host.showSettings() }
                }
            }
            if (view.layoutParams == null)
                view.layoutParams = RecyclerView.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
            return object : RecyclerView.ViewHolder(view) {}
        }

        override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
            when (val row = rows[position]) {
                is Row.Header -> (holder.itemView as TextView).text = row.text
                is Row.Empty -> (holder.itemView as TextView).text = row.text
                is Row.Item -> bind(holder.itemView, row)
                else -> {}
            }
        }
    }

    private fun bind(view: View, item: Row.Item) {
        val look = lookOf(item)
        val radius = dp(16).toFloat()
        val top = if (item.isFirst) radius else 0f
        val bottom = if (item.isLast) radius else 0f
        view.background = GradientDrawable().apply {
            setColor(activity.getColor(R.color.subtle_bg))
            cornerRadii = floatArrayOf(top, top, top, top, bottom, bottom, bottom, bottom)
        }
        view.findViewById<View>(R.id.download_divider).isVisible = !item.isFirst

        val icon = view.findViewById<ImageView>(R.id.download_icon)
        icon.setImageResource(look.icon)
        icon.imageTintList = ColorStateList.valueOf(activity.getColor(if (look.isMissing) R.color.text_secondary else R.color.accent))

        val title = view.findViewById<TextView>(R.id.download_title)
        title.text = item.fileName
        title.paintFlags = if (look.isMissing) title.paintFlags or Paint.STRIKE_THRU_TEXT_FLAG else title.paintFlags and Paint.STRIKE_THRU_TEXT_FLAG.inv()
        title.setTextColor(activity.getColor(if (look.isMissing) R.color.text_secondary else R.color.text_primary))
        view.findViewById<TextView>(R.id.download_subtitle).text = look.subtitle

        val progress = view.findViewById<LinearProgressIndicator>(R.id.download_progress)
        val fraction = look.progress
        progress.isVisible = fraction != null
        if (fraction != null) {
            if (fraction < 0) {
                if (!progress.isIndeterminate) {
                    // An indicator that shows only changes into an indeterminate one.
                    progress.isVisible = false
                    progress.isIndeterminate = true
                    progress.isVisible = true
                }
            } else {
                progress.isIndeterminate = false
                progress.setProgressCompat((fraction * 1000).toInt(), false)
            }
        }

        bindAction(view.findViewById(R.id.download_primary), look.primary)
        bindAction(view.findViewById(R.id.download_secondary), look.secondary)
        val row = view.findViewById<View>(R.id.download_row)
        val onTap = look.onTap
        row.setOnClickListener(if (onTap != null) View.OnClickListener { onTap() } else null)
        row.isClickable = onTap != null
        // The menu also opens from a long press, as in Chrome.
        val menu = look.secondary?.takeIf { it.icon == R.drawable.ic_more_vert }
        row.setOnLongClickListener(if (menu != null) View.OnLongClickListener {
            menu.perform(view.findViewById(R.id.download_secondary))
            true
        } else null)
        row.isLongClickable = menu != null
    }

    private fun bindAction(button: ImageButton, action: Action?) {
        button.isVisible = action != null
        if (action == null)
            return
        button.setImageResource(action.icon)
        button.imageTintList = ColorStateList.valueOf(activity.getColor(R.color.icon_tint))
        button.contentDescription = action.description
        button.setOnClickListener { action.perform(it) }
    }

    companion object {
        private const val PREFERENCES = "downloads_page"
        private const val KEY_NOTIFY_CARD_DISMISSED = "notify_card_dismissed"
        /** How long the page waits to show changes to the downloads, which come many times a second. */
        private const val REFRESH_DELAY_MS = 250L
        /** How often the page asks DownloadManager how its downloads from before go. */
        private const val LEGACY_REFRESH_MS = 2000L

        private const val VIEW_NOTIFY = 0
        private const val VIEW_HEADER = 1
        private const val VIEW_ITEM = 2
        private const val VIEW_EMPTY = 3
        private const val VIEW_FOOTER = 4
    }
}
