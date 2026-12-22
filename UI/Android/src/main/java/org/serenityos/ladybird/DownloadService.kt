/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.icu.text.MeasureFormat
import android.icu.util.Measure
import android.icu.util.MeasureUnit
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.text.format.Formatter
import android.util.Log
import java.util.Locale

/**
 * Keeps the app in the foreground while a download runs or a file is saved into the Downloads folder: Android would
 * otherwise freeze the app, and the Hub with it, soon after the user leaves it, and may end it. Its notification shows
 * how the downloads go, with ways to pause and cancel them. See [DownloadCenter].
 */
class DownloadService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private var lastRefresh = 0L
    private var refreshPending = false
    private var isForeground = false
    private var lastStartId = 0

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        val action = intent?.getIntExtra(EXTRA_ACTION, NO_ACTION) ?: NO_ACTION
        if (action != NO_ACTION)
            DownloadCenter.act(intent!!.getLongExtra(EXTRA_ID, 0), action)
        // Started with startForegroundService(), which Android expects to be answered by startForeground().
        refresh(mustStartForeground = intent?.getBooleanExtra(EXTRA_FOREGROUND, false) == true)
        return START_NOT_STICKY
    }

    /** Android 15 and later let an app download in the background for 6 hours a day: what still runs is paused. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        Log.w(TAG, "Android stopped the downloads in the background, which are paused")
        DownloadCenter.pauseAll()
        stop()
    }

    override fun onDestroy() {
        handler.removeCallbacksAndMessages(null)
        if (instance === this)
            instance = null
        super.onDestroy()
    }

    /** Shows the downloads soon: not more often than Android shows a notification's changes. */
    private fun scheduleRefresh() {
        if (refreshPending)
            return
        val wait = lastRefresh + REFRESH_INTERVAL_MS - SystemClock.elapsedRealtime()
        if (wait <= 0 || !DownloadCenter.keepsRunning) {
            refresh()
            return
        }
        refreshPending = true
        handler.postDelayed({
            refreshPending = false
            refresh()
        }, wait)
    }

    private fun refresh(mustStartForeground: Boolean = false) {
        lastRefresh = SystemClock.elapsedRealtime()
        val busy = DownloadCenter.pending.filter { it.isRunning || it.phase == DownloadCenter.Phase.Saving }
        if (busy.isEmpty()) {
            if (mustStartForeground)
                startForegroundWith(progressNotification(this, busy))
            stop()
            return
        }
        startForegroundWith(progressNotification(this, busy))
    }

    private fun startForegroundWith(notification: Notification) {
        try {
            startForeground(PROGRESS_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            isForeground = true
        } catch (e: Exception) {
            // Android refuses when the app is out of sight, unless the user has just used it. The download goes on
            // while Android lets the app run.
            Log.w(TAG, "Can't keep downloading in the background: ${e.message}")
            runCatching { getSystemService(NotificationManager::class.java).notify(PROGRESS_ID, notification) }
        }
    }

    private fun stop() {
        handler.removeCallbacksAndMessages(null)
        refreshPending = false
        if (isForeground) {
            stopForeground(STOP_FOREGROUND_REMOVE)
            isForeground = false
        }
        getSystemService(NotificationManager::class.java).cancel(PROGRESS_ID)
        // A start that came in since, for a download that just started, keeps the service.
        if (stopSelfResult(lastStartId) && instance === this)
            instance = null
    }

    companion object {
        private const val TAG = "Ladybird"
        const val CHANNEL_ID = "downloads"
        private const val PROGRESS_ID = 0x646c6400
        private const val REFRESH_INTERVAL_MS = 1000L
        private const val EXTRA_ACTION = "org.serenityos.ladybird.DOWNLOAD_ACTION"
        private const val EXTRA_ID = "org.serenityos.ladybird.DOWNLOAD_ID"
        private const val EXTRA_FOREGROUND = "org.serenityos.ladybird.DOWNLOAD_FOREGROUND"
        private const val NO_ACTION = -1

        private var instance: DownloadService? = null

        /** Shows how the downloads go, and starts or stops keeping the app in the foreground. */
        fun update(context: Context) {
            instance?.let {
                it.scheduleRefresh()
                return
            }
            if (!DownloadCenter.keepsRunning)
                return
            try {
                context.startForegroundService(Intent(context, DownloadService::class.java).putExtra(EXTRA_FOREGROUND, true))
            } catch (e: Exception) {
                // As in startForegroundWith().
                Log.w(TAG, "Can't keep downloading in the background: ${e.message}")
            }
        }

        /** Tells the user of what happened to a download while they don't see the app. */
        fun notify(context: Context, event: DownloadCenter.Event) {
            val manager = context.getSystemService(NotificationManager::class.java)
            if (!manager.areNotificationsEnabled())
                return
            createChannel(context)
            val builder = Notification.Builder(context, CHANNEL_ID)
                .setAutoCancel(true)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
            val key: String
            when (event) {
                is DownloadCenter.Event.Saved -> {
                    val entry = event.entry
                    key = entry.contentUri ?: entry.fileName
                    builder.setSmallIcon(android.R.drawable.stat_sys_download_done)
                        .setContentTitle(entry.fileName)
                        .setContentText(DownloadText.doneSummary(context, entry.size, entry.url))
                        .setContentIntent(openDownloadIntent(context, entry))
                        .setCategory(Notification.CATEGORY_STATUS)
                }
                is DownloadCenter.Event.Failed -> {
                    key = "${event.download.id}"
                    builder.setSmallIcon(android.R.drawable.stat_notify_error)
                        .setContentTitle(event.download.fileName)
                        .setContentText(context.getString(R.string.download_failed_notification))
                        .setContentIntent(showDownloadsIntent(context))
                        .setCategory(Notification.CATEGORY_ERROR)
                }
                is DownloadCenter.Event.NotSaved -> {
                    key = "${event.download.id}"
                    builder.setSmallIcon(android.R.drawable.stat_notify_error)
                        .setContentTitle(event.download.fileName)
                        .setContentText(context.getString(R.string.download_not_saved, event.download.saveError.orEmpty()))
                        .setContentIntent(showDownloadsIntent(context))
                        .setCategory(Notification.CATEGORY_ERROR)
                }
                is DownloadCenter.Event.PausedByError -> {
                    val download = event.download
                    key = "${download.id}"
                    builder.setSmallIcon(android.R.drawable.stat_sys_warning)
                        .setContentTitle(download.fileName)
                        .setContentText(context.getString(R.string.download_state_paused_error, download.state.error.orEmpty()))
                        .setContentIntent(showDownloadsIntent(context))
                        .addAction(Notification.Action.Builder(null, context.getString(R.string.resume),
                            actionIntent(context, download.id, DownloadCenter.ACTION_RESUME)).build())
                }
                is DownloadCenter.Event.Started -> return
            }
            runCatching { manager.notify(PROGRESS_ID + 1 + (key.hashCode() and 0xffff), builder.build()) }
        }

        fun createChannel(context: Context) {
            // Made again each time: that renames an existing channel into the language of the phone, and keeps what the user set.
            context.getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL_ID, context.getString(R.string.downloads), NotificationManager.IMPORTANCE_LOW).apply {
                    setShowBadge(false)
                })
        }

        private fun progressNotification(context: Context, busy: List<DownloadCenter.Download>): Notification {
            createChannel(context)
            val builder = Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(android.R.drawable.stat_sys_download)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setCategory(Notification.CATEGORY_PROGRESS)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .setContentIntent(showDownloadsIntent(context))
            val single = busy.singleOrNull()
            when {
                busy.isEmpty() -> builder.setContentTitle(context.getString(R.string.downloads))
                single != null && single.phase == DownloadCenter.Phase.Saving -> builder
                    .setContentTitle(single.fileName)
                    .setContentText(context.getString(R.string.download_state_saving))
                    .setProgress(0, 0, true)
                single != null -> {
                    val state = single.state
                    builder.setContentTitle(single.fileName)
                        .setContentText(DownloadText.progress(context, state.downloadedBytes, state.totalBytes, state.bytesPerSecond))
                    val fraction = DownloadKinds.fractionDone(state.downloadedBytes, state.totalBytes)
                    builder.setProgress(1000, ((fraction ?: 0f) * 1000).toInt(), fraction == null)
                    if (state.canResume)
                        builder.addAction(Notification.Action.Builder(null, context.getString(R.string.pause),
                            actionIntent(context, single.id, DownloadCenter.ACTION_PAUSE)).build())
                    builder.addAction(Notification.Action.Builder(null, context.getString(android.R.string.cancel),
                        actionIntent(context, single.id, DownloadCenter.ACTION_CANCEL)).build())
                }
                else -> {
                    val downloaded = busy.sumOf { it.state.downloadedBytes }
                    val total = if (busy.all { it.state.totalBytes > 0 }) busy.sumOf { it.state.totalBytes } else -1L
                    builder.setContentTitle(context.resources.getQuantityString(R.plurals.downloading_files, busy.size, busy.size))
                        .setContentText(DownloadText.progress(context, downloaded, total, -1))
                    val fraction = DownloadKinds.fractionDone(downloaded, total)
                    builder.setProgress(1000, ((fraction ?: 0f) * 1000).toInt(), fraction == null)
                }
            }
            return builder.build()
        }

        private fun actionIntent(context: Context, id: Long, action: Int): PendingIntent {
            val intent = Intent(context, DownloadService::class.java).putExtra(EXTRA_ACTION, action).putExtra(EXTRA_ID, id)
            return PendingIntent.getService(context, (id * 8 + action).toInt(), intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        }

        fun showDownloadsIntent(context: Context): PendingIntent {
            val intent = Intent(context, LadybirdActivity::class.java).setAction(LadybirdActivity.ACTION_SHOW_DOWNLOADS)
            return PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        }

        private fun openDownloadIntent(context: Context, entry: Downloads.Entry): PendingIntent {
            val intent = Intent(context, LadybirdActivity::class.java)
                .setAction(LadybirdActivity.ACTION_OPEN_DOWNLOAD)
                .putExtra(LadybirdActivity.EXTRA_DOWNLOAD_URI, entry.contentUri)
            return PendingIntent.getActivity(context, (entry.contentUri ?: entry.fileName).hashCode(), intent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        }
    }
}

/** How the downloads page and the notifications put sizes, speeds and times. */
object DownloadText {
    fun size(context: Context, bytes: Long): String = Formatter.formatShortFileSize(context, bytes)

    /** "5.2 MB of 132 MB · 2 min left", or as much of it as is known. */
    fun progress(context: Context, downloadedBytes: Long, totalBytes: Long, bytesPerSecond: Long): String {
        val done = if (totalBytes > 0)
            context.getString(R.string.download_progress, size(context, downloadedBytes), size(context, totalBytes))
        else
            size(context, downloadedBytes)
        val seconds = DownloadKinds.secondsLeft(downloadedBytes, totalBytes, bytesPerSecond)
        return when {
            seconds != null -> "$done · ${context.getString(R.string.download_time_left, duration(seconds))}"
            bytesPerSecond > 0 -> "$done · ${context.getString(R.string.download_speed, size(context, bytesPerSecond))}"
            else -> done
        }
    }

    /** "2 min", "1 hr", "5 sec" in the language of the phone. */
    fun duration(seconds: Long): String {
        val format = MeasureFormat.getInstance(Locale.getDefault(), MeasureFormat.FormatWidth.SHORT)
        return when {
            seconds >= 3600 -> format.format(Measure((seconds + 1800) / 3600, MeasureUnit.HOUR))
            seconds >= 60 -> format.format(Measure((seconds + 30) / 60, MeasureUnit.MINUTE))
            else -> format.format(Measure(seconds.coerceAtLeast(1), MeasureUnit.SECOND))
        }
    }

    /** "132 MB · github.com" for a file that's done. */
    fun doneSummary(context: Context, bytes: Long, url: String): String {
        val parts = mutableListOf<String>()
        if (bytes >= 0)
            parts.add(size(context, bytes))
        source(context, url)?.let { parts.add(it) }
        return parts.joinToString(" · ")
    }

    /** Where a file came from: the site's host, or that the page made it. */
    fun source(context: Context, url: String): String? = when {
        url.isEmpty() -> null
        url.startsWith("data:") || url.startsWith("blob:") -> context.getString(R.string.saved_from_page)
        else -> BrowserStore.hostOf(url).ifEmpty { null }
    }
}
