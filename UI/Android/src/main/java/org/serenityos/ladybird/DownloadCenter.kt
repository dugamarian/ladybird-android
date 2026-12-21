/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import java.io.File
import java.util.concurrent.Executors

/**
 * The downloads of the engine, for as long as the process lives. The Hub downloads each file among the app's own files,
 * where nothing else can see it. Once it's done, the file is the app's: if the user lets it into the Downloads folder
 * (see [Host.askToKeep]), it's copied there in the background, then listed among [downloads] and gone from here.
 *
 * The activity relays what the Hub says of its downloads, and while it's there, it asks the user and tells them what
 * happens. Downloads go on while it isn't, as [DownloadService] keeps the app in the foreground while any runs, so that
 * Android doesn't freeze or end it. Everything here runs on the main thread.
 */
object DownloadCenter {
    private const val TAG = "Ladybird"

    // WebView::FileDownloader::DownloadStatus
    const val STATUS_IN_PROGRESS = 0
    const val STATUS_PAUSED = 1
    const val STATUS_COMPLETED = 2
    const val STATUS_CANCELED = 3
    const val STATUS_FAILED = 4

    // AndroidApplication::DownloadEvent
    const val EVENT_EXISTING = 0
    const val EVENT_ADDED = 1
    const val EVENT_UPDATED = 2

    // DownloadAction in LadybirdActivity.cpp
    const val ACTION_PAUSE = 0
    const val ACTION_RESUME = 1
    const val ACTION_CANCEL = 2
    const val ACTION_RETRY = 3
    const val ACTION_REMOVE = 4

    /** How long a download that the user asked for, such as from a link's menu, counts as theirs before it starts. */
    private const val USER_REQUEST_MILLIS = 60_000L

    /** A download of the Hub, as the Hub last described it. Sizes and speeds that aren't known are -1. */
    data class HubState(
        val url: String,
        val destination: String,
        val status: Int,
        val downloadedBytes: Long,
        val totalBytes: Long,
        val isPrivate: Boolean,
        /** Why the download failed, or why the engine paused it by itself, such as when its connections stalled. */
        val error: String?,
        val canResume: Boolean,
        val canRetry: Boolean,
        val bytesPerSecond: Long,
        val createdMillis: Long,
    )

    enum class Phase {
        /** The Hub has it: it runs, is paused, failed or was canceled, as its status says. */
        Hub,
        /** It's done, and waits for the user to let it into the Downloads folder. */
        Asking,
        /** It's being copied into the Downloads folder. */
        Saving,
        /** It couldn't be copied into the Downloads folder, and is still among the app's files. */
        NotSaved,
    }

    /** A download whose file isn't in the Downloads folder yet. */
    class Download internal constructor(
        /** The Hub's ID for it, or a negative one for a file that the app found without the Hub (see [recover]). */
        val id: Long,
        state: HubState,
    ) {
        var state = state
            internal set
        var phase = Phase.Hub
            internal set
        /** Why the file couldn't go into the Downloads folder, while it's [Phase.NotSaved]. */
        var saveError: String? = null
            internal set
        /** Whether the user let the file into the Downloads folder, or didn't have to be asked. */
        internal var approved = false
        /** Whether the question about it is on screen. */
        internal var isAsked = false
        /** The tab on screen when it started: the Hub doesn't say which page started a download. */
        internal var tabId: Long? = null
        /** Whether the user asked for it, rather than a page. */
        internal var byUser = false
        /** Whether the Hub took it up again from before the app last ended, when the user may have been asked about it. */
        internal var restored = false
        /** Whether the user heard that the engine paused it by itself, until it goes on. */
        internal var toldOfPause = false

        val fileName: String get() = File(state.destination).name
        val url get() = state.url
        val isPrivate get() = state.isPrivate
        val isRunning get() = phase == Phase.Hub && state.status == STATUS_IN_PROGRESS
        val isPaused get() = phase == Phase.Hub && state.status == STATUS_PAUSED
        /** Whether the Hub still works on it, or would once it's resumed. */
        val isActive get() = isRunning || isPaused
    }

    /** What happened to a download, for the user. */
    sealed class Event {
        class Started(val download: Download) : Event()
        class PausedByError(val download: Download) : Event()
        class Failed(val download: Download) : Event()
        class Saved(val entry: Downloads.Entry) : Event()
        class NotSaved(val download: Download) : Event()
    }

    /** What shows the downloads to the user: the activity, while there is one. */
    interface Host {
        /** Whether the user sees the host now. */
        val isVisible: Boolean

        /**
         * Asks the user whether [download] may go into the Downloads folder, unless they needn't be asked, and calls
         * [answer] with what they chose. Doesn't call it if the host goes before the user answers.
         */
        fun askToKeep(download: Download, answer: (Boolean) -> Unit)

        fun tell(event: Event)
    }

    lateinit var downloads: Downloads
        private set
    private lateinit var context: Context

    /** Where the Hub downloads to. */
    lateinit var directory: File
        private set
    /** Where it downloaded to before: the cache, which Android may empty, and so lose a file before it was saved. */
    private lateinit var oldDirectory: File

    /** Whether the Hub runs, and so can be told what to do with its downloads. */
    var hubStarted = false
        private set

    private val items = LinkedHashMap<Long, Download>()
    /** The downloads of the Hub that the app no longer lists, whose news are of no use, such as ones it removed. */
    private val forgotten = HashSet<Long>()
    private var nextLocalId = -1L
    private var recovered = false
    private var host: Host? = null
    private val userRequests = HashMap<String, Long>()
    private val listeners = mutableListOf<() -> Unit>()
    private val main by lazy { Handler(Looper.getMainLooper()) }
    /** Copies the files into the Downloads folder, one at a time, as large ones take a while. */
    private val io by lazy { Executors.newSingleThreadExecutor { Thread(it, "Downloads").apply { isDaemon = true } } }

    /** The downloads whose files aren't in the Downloads folder yet, the newest first. */
    val pending: List<Download> get() = items.values.sortedByDescending { it.state.createdMillis }

    /** Whether the app has to stay in the foreground: while a download runs or a file is copied. */
    val keepsRunning get() = items.values.any { it.isRunning || it.phase == Phase.Saving }

    /** Sets up what lasts as long as the process, before the Hub starts. */
    fun init(context: Context) {
        if (::context.isInitialized)
            return
        this.context = context.applicationContext
        downloads = Downloads(this.context)
        directory = File(context.filesDir, "downloads").apply { mkdirs() }
        oldDirectory = File(context.cacheDir, "downloads")
    }

    fun hubDidStart() {
        hubStarted = true
        recover()
    }

    fun attach(host: Host) {
        this.host = host
        // What a host that went didn't get an answer to.
        for (download in items.values.toList()) {
            if (!download.approved && !download.isAsked)
                ask(download)
        }
    }

    fun detach(host: Host) {
        if (this.host !== host)
            return
        this.host = null
        for (download in items.values)
            download.isAsked = false
    }

    fun addListener(listener: () -> Unit) = listeners.add(listener)

    fun removeListener(listener: () -> Unit) = listeners.remove(listener)

    /** The user asked for [url] to be downloaded, rather than a page. */
    fun userRequested(url: String) {
        val now = SystemClock.elapsedRealtime()
        userRequests.entries.removeAll { now - it.value > USER_REQUEST_MILLIS }
        userRequests[url] = now
    }

    private fun takeUserRequest(url: String): Boolean {
        val time = userRequests.remove(url) ?: return false
        return SystemClock.elapsedRealtime() - time <= USER_REQUEST_MILLIS
    }

    /** The number of incognito downloads that still run or are paused, which closing incognito tabs cancels. */
    val activePrivateCount get() = items.values.count { it.isPrivate && it.isActive }

    // --- What the Hub says ---

    /** A download of the Hub started, changed, or was there when the app connected to the Hub. [tabId] is the tab on screen. */
    fun hubDownloadChanged(event: Int, id: Long, state: HubState, tabId: Long?) {
        if (id in forgotten)
            return
        var download = items[id]
        val isNew = download == null
        if (download == null) {
            download = Download(id, state)
            items[id] = download
            if (event == EVENT_EXISTING) {
                // One the Hub took up again from before the app last ended, which the user may have been asked about
                // then. Only a file that can install an app is asked about again, once it's done.
                download.restored = true
                download.approved = !Downloads.installsApp(download.fileName, "")
            } else {
                download.tabId = tabId
                download.byUser = takeUserRequest(state.url)
            }
        }
        if (download.phase != Phase.Hub)
            return
        val previous = download.state
        download.state = state
        if (isNew && event != EVENT_EXISTING) {
            host?.tell(Event.Started(download))
            ask(download)
        }
        when (state.status) {
            STATUS_PAUSED -> if (state.error != null && !download.toldOfPause && event != EVENT_EXISTING) {
                download.toldOfPause = true
                tell(Event.PausedByError(download))
            }
            STATUS_COMPLETED -> finished(download)
            STATUS_FAILED -> if (previous.status != STATUS_FAILED || isNew) {
                if (event != EVENT_EXISTING)
                    tell(Event.Failed(download))
            }
        }
        if (state.status != STATUS_PAUSED)
            download.toldOfPause = false
        changed()
    }

    /** The Hub no longer lists a download, such as an incognito one once the last incognito tab closed. */
    fun hubDownloadRemoved(id: Long) {
        forgotten.add(id)
        val download = items[id] ?: return
        // Once the Hub is done with a file, it's the app's until it's in the Downloads folder.
        if (download.phase != Phase.Hub)
            return
        items.remove(id)
        changed()
    }

    // --- What the user does ---

    fun pause(download: Download) = act(download, ACTION_PAUSE)

    fun resume(download: Download) {
        download.toldOfPause = false
        act(download, ACTION_RESUME)
    }

    /** Stops a download that runs, or drops a file that's done but not in the Downloads folder. */
    fun cancel(download: Download) {
        when (download.phase) {
            Phase.Hub -> act(download, ACTION_CANCEL)
            Phase.Asking, Phase.NotSaved -> drop(download)
            Phase.Saving -> {}
        }
    }

    /** Tries again what went wrong: the download, or copying its file into the Downloads folder. */
    fun retry(download: Download, downloadAgain: (url: String, isPrivate: Boolean) -> Unit) {
        when {
            download.phase == Phase.NotSaved -> save(download)
            download.phase == Phase.Asking -> ask(download)
            download.isPaused -> resume(download)
            download.phase == Phase.Hub && download.state.canRetry -> act(download, ACTION_RETRY)
            download.phase == Phase.Hub && download.url.isNotEmpty() -> {
                // The Hub can't make the request again by itself, such as when a form sent it: a new download from a
                // page asks for the file again.
                drop(download)
                userRequested(download.url)
                downloadAgain(download.url, download.isPrivate)
            }
        }
    }

    /** Takes a download off the list, stopping it first, and deletes its file unless it's in the Downloads folder. */
    fun remove(download: Download) {
        if (download.phase == Phase.Saving)
            return
        drop(download)
    }

    /** Writes the file of a data: URL, which the page has already, into the Downloads folder. Throws as [Downloads.saveDataUrl]. */
    fun saveDataUrl(url: String, isPrivate: Boolean): Downloads.Entry = downloads.saveDataUrl(url, "", isPrivate).also { changed() }

    /** Deletes a file in the Downloads folder that the browser downloaded, and takes it off the list. */
    fun delete(entry: Downloads.Entry) {
        downloads.delete(entry)
        changed()
    }

    /** Deletes every file that the browser downloaded, stops every download, and empties the list. */
    fun deleteAll() {
        for (download in items.values.toList()) {
            if (download.phase != Phase.Saving)
                drop(download)
        }
        downloads.deleteAll()
        changed()
    }

    /** Pauses every download that can be, and cancels the rest. */
    fun pauseAll() {
        for (download in items.values.filter { it.isRunning })
            act(download, if (download.state.canResume) ACTION_PAUSE else ACTION_CANCEL)
    }

    /** An action on a download from a notification, which only has its ID. */
    fun act(id: Long, action: Int) {
        val download = items[id] ?: return
        when (action) {
            ACTION_PAUSE -> pause(download)
            ACTION_RESUME -> resume(download)
            ACTION_CANCEL -> cancel(download)
        }
    }

    private fun act(download: Download, action: Int) {
        if (download.id >= 0 && hubStarted && download.phase == Phase.Hub)
            nativeDownloadAction(download.id, action)
    }

    /** Forgets a download: stops it, has the Hub forget it too, and deletes its file unless it's been saved. */
    private fun drop(download: Download) {
        items.remove(download.id)
        if (download.id >= 0) {
            forgotten.add(download.id)
            if (hubStarted) {
                if (download.isActive)
                    nativeDownloadAction(download.id, ACTION_CANCEL)
                nativeDownloadAction(download.id, ACTION_REMOVE)
            }
        }
        if (download.phase == Phase.Asking || download.phase == Phase.NotSaved)
            deleteQuietly(File(download.state.destination))
        changed()
    }

    // --- Into the Downloads folder ---

    private fun ask(download: Download) {
        if (download.approved || download.isAsked || (download.restored && download.phase != Phase.Asking))
            return
        val host = host
        if (host == null) {
            // Nothing can ask the user: a file of the kind that can install an app waits for an activity that can.
            if (!Downloads.installsApp(download.fileName, ""))
                answered(download, true)
            return
        }
        download.isAsked = true
        host.askToKeep(download) { keep ->
            download.isAsked = false
            answered(download, keep)
        }
    }

    private fun answered(download: Download, keep: Boolean) {
        if (items[download.id] !== download)
            return
        if (!keep) {
            drop(download)
            return
        }
        download.approved = true
        if (download.phase == Phase.Asking)
            save(download)
        changed()
    }

    /** The Hub finished a download, which the app takes over from it. */
    private fun finished(download: Download) {
        if (download.approved) {
            save(download)
        } else {
            download.phase = Phase.Asking
            ask(download)
        }
    }

    private fun save(download: Download) {
        val source = File(download.state.destination)
        download.phase = Phase.Saving
        download.saveError = null
        changed()
        val started = download.state.createdMillis.takeIf { it > 0 } ?: System.currentTimeMillis()
        io.execute {
            val result = runCatching { downloads.copyIntoDownloads(source) }
            main.post { saved(download, result, started) }
        }
    }

    private fun saved(download: Download, result: Result<Downloads.Saved>, started: Long) {
        if (items[download.id] !== download)
            return
        val saved = result.getOrElse { e ->
            Log.w(TAG, "Couldn't save ${download.fileName} into the Downloads folder: $e")
            download.phase = Phase.NotSaved
            download.saveError = e.message ?: e.javaClass.simpleName
            tell(Event.NotSaved(download))
            changed()
            return
        }
        items.remove(download.id)
        if (download.id >= 0) {
            forgotten.add(download.id)
            if (hubStarted)
                nativeDownloadAction(download.id, ACTION_REMOVE)
        }
        val entry = downloads.add(saved, download.url, download.isPrivate, started)
        tell(Event.Saved(entry))
        changed()
    }

    /**
     * Finds the files that the Hub finished but that never reached the Downloads folder, such as when Android ended the
     * app first, and saves them now. Deletes the parts of downloads left in the folder that the Hub no longer uses.
     */
    private fun recover() {
        if (recovered)
            return
        recovered = true
        val destinations = items.values.map { File(it.state.destination).absolutePath }.toSet()
        for (folder in listOf(directory, oldDirectory)) {
            val files = folder.listFiles() ?: continue
            for (file in files.sortedBy { it.lastModified() }) {
                if (!file.isFile)
                    continue
                val partOf = DownloadKinds.temporaryDownloadId(file.name)
                if (partOf != null) {
                    // The Hub sweeps those it leaves in the folder it downloads to, once nothing can write to them.
                    if (folder == oldDirectory && partOf !in items)
                        deleteQuietly(file)
                    continue
                }
                if (file.absolutePath in destinations)
                    continue
                val download = Download(nextLocalId--, HubState(
                    url = "", destination = file.absolutePath, status = STATUS_COMPLETED, downloadedBytes = file.length(),
                    totalBytes = file.length(), isPrivate = false, error = null, canResume = false, canRetry = false,
                    bytesPerSecond = -1, createdMillis = file.lastModified()))
                download.approved = !Downloads.installsApp(file.name, "")
                items[download.id] = download
                Log.i(TAG, "Saving ${file.name}, which was downloaded but not saved before the app last ended")
                finished(download)
            }
        }
        // Only goes once it's empty.
        oldDirectory.delete()
    }

    // --- Telling ---

    private fun tell(event: Event) {
        val host = host
        host?.tell(event)
        if (host?.isVisible != true)
            DownloadService.notify(context, event)
    }

    private fun changed() {
        DownloadService.update(context)
        for (listener in listeners.toList())
            listener()
    }

    private fun deleteQuietly(file: File) {
        if (!file.delete() && file.exists())
            Log.w(TAG, "Couldn't delete ${file.name}")
    }

    @JvmStatic
    private external fun nativeDownloadAction(id: Long, action: Int)
}
