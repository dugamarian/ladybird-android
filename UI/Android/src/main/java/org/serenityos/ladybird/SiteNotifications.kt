/**
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.net.Uri
import androidx.core.content.ContextCompat
import java.util.UUID

/**
 * The notifications of sites, as Android notifications. What becomes of them goes back to the page: shown, failed,
 * clicked, or closed by the user.
 *
 * It goes with the engine, which outlives the activity. Everything happens on the main thread.
 */
class SiteNotifications(context: Context, private val onEvent: (id: Long, event: Int) -> Unit) {
    private val context = context.applicationContext
    private val manager = context.getSystemService(NotificationManager::class.java)

    /** The ID that Android knows each notification of the engine by. A replacing notification takes over the ID. */
    private val androidIds = mutableMapOf<Long, Int>()
    private var nextAndroidId = 1

    /** Tells the intents of these notifications from ones that other apps send, as the activity is open to every app. */
    private val token = UUID.randomUUID().toString()
    private var isReceiverRegistered = false

    private val dismissReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.getStringExtra(EXTRA_TOKEN) != token)
                return
            val id = intent.getLongExtra(EXTRA_ID, -1)
            if (androidIds.remove(id) != null)
                onEvent(id, EVENT_CLOSED)
        }
    }

    fun show(id: Long, replaces: Long, title: String, body: String, attribution: String, silent: Int, renotify: Boolean, icon: Bitmap?) {
        if (!canPost()) {
            onEvent(id, EVENT_FAILED)
            return
        }
        ensureSetUp()
        val replaced = if (replaces >= 0) androidIds.remove(replaces) else null
        val androidId = replaced ?: nextAndroidId++
        androidIds[id] = androidId

        // A page can ask for a notification without a sound or vibration, which Android sets by the channel.
        val builder = Notification.Builder(context, if (silent == 1) SILENT_CHANNEL_ID else CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_public)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(Notification.BigTextStyle().bigText(body))
            .setSubText(Uri.parse(attribution).host ?: attribution)
            .setShowWhen(true)
            .setAutoCancel(true)
            .setCategory(Notification.CATEGORY_MESSAGE)
            // A notification that replaces another one with the same tag only makes a sound if the page asks for it.
            .setOnlyAlertOnce(replaced != null && !renotify)
            .setContentIntent(clickIntent(id, androidId))
            .setDeleteIntent(dismissIntent(id, androidId))
        icon?.let { builder.setLargeIcon(it) }
        try {
            manager.notify(androidId, builder.build())
            onEvent(id, EVENT_SHOWN)
        } catch (e: Exception) {
            androidIds.remove(id)
            onEvent(id, EVENT_FAILED)
        }
    }

    /** The page or the engine closed the notification, which it already knows of. */
    fun close(id: Long) {
        androidIds.remove(id)?.let { manager.cancel(it) }
    }

    /** Handles an intent of a tapped notification. False if it's no such intent. */
    fun handleClick(intent: Intent): Boolean {
        if (intent.action != ACTION_CLICK)
            return false
        if (intent.getStringExtra(EXTRA_TOKEN) == token) {
            val id = intent.getLongExtra(EXTRA_ID, -1)
            if (androidIds.remove(id) != null)
                onEvent(id, EVENT_CLICKED)
        }
        return true
    }

    /** Whether Android shows the notifications of the app, which the user can turn off for the app or its channel. */
    fun canPost(): Boolean {
        if (!manager.areNotificationsEnabled())
            return false
        val channel = manager.getNotificationChannel(CHANNEL_ID) ?: return true
        return channel.importance != NotificationManager.IMPORTANCE_NONE
    }

    private fun ensureSetUp() {
        // Made again each time: that renames an existing channel into the language of the phone, and keeps what the user set.
        manager.createNotificationChannel(NotificationChannel(CHANNEL_ID, context.getString(R.string.sites_channel), NotificationManager.IMPORTANCE_DEFAULT))
        manager.createNotificationChannel(NotificationChannel(SILENT_CHANNEL_ID, context.getString(R.string.sites_silent_channel), NotificationManager.IMPORTANCE_LOW))
        if (!isReceiverRegistered) {
            ContextCompat.registerReceiver(context, dismissReceiver, IntentFilter(ACTION_DISMISS), ContextCompat.RECEIVER_NOT_EXPORTED)
            isReceiverRegistered = true
        }
    }

    private fun clickIntent(id: Long, androidId: Int): PendingIntent {
        val intent = Intent(context, LadybirdActivity::class.java)
            .setAction(ACTION_CLICK)
            .putExtra(EXTRA_ID, id)
            .putExtra(EXTRA_TOKEN, token)
            .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
        return PendingIntent.getActivity(context, androidId, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    private fun dismissIntent(id: Long, androidId: Int): PendingIntent {
        val intent = Intent(ACTION_DISMISS)
            .setPackage(context.packageName)
            .putExtra(EXTRA_ID, id)
            .putExtra(EXTRA_TOKEN, token)
        return PendingIntent.getBroadcast(context, androidId, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    companion object {
        // Mirrored in LadybirdActivity.cpp.
        const val EVENT_SHOWN = 0
        const val EVENT_FAILED = 1
        const val EVENT_CLICKED = 2
        const val EVENT_CLOSED = 3

        private const val CHANNEL_ID = "sites"
        private const val SILENT_CHANNEL_ID = "sites-silent"
        private const val ACTION_CLICK = "org.serenityos.ladybird.NOTIFICATION_CLICK"
        private const val ACTION_DISMISS = "org.serenityos.ladybird.NOTIFICATION_DISMISS"
        private const val EXTRA_ID = "id"
        private const val EXTRA_TOKEN = "token"
    }
}
