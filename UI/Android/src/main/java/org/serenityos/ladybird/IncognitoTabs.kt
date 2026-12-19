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
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.drawable.Icon

/**
 * As in Chrome: the shortcuts on a long tap of the app's icon, which open a new tab or a new incognito tab, and the
 * notification that shows while incognito tabs are open, which closes them all when tapped.
 */
object IncognitoTabs {
    /** The actions of the shortcuts' intents. Any app can send them, and all they do is open an empty tab. */
    const val ACTION_NEW_TAB = "org.serenityos.ladybird.NEW_TAB"
    const val ACTION_NEW_INCOGNITO_TAB = "org.serenityos.ladybird.NEW_INCOGNITO_TAB"

    internal const val ACTION_CLOSE = "org.serenityos.ladybird.CLOSE_INCOGNITO_TABS"
    private const val CHANNEL_ID = "incognito"
    private const val NOTIFICATION_ID = 0x696e636f

    /** Puts the shortcuts on the app's icon. Android keeps them, and this replaces them with those of this version. */
    fun addShortcuts(context: Context) {
        runCatching {
            val manager = context.getSystemService(ShortcutManager::class.java) ?: return
            fun shortcut(id: String, label: String, icon: Int, action: String, rank: Int) =
                ShortcutInfo.Builder(context, id)
                    .setShortLabel(label)
                    .setLongLabel(label)
                    .setIcon(Icon.createWithResource(context, icon))
                    .setIntent(Intent(context, LadybirdActivity::class.java).setAction(action))
                    .setRank(rank)
                    .build()
            manager.dynamicShortcuts = listOf(
                shortcut("new_tab", context.getString(R.string.new_tab), R.drawable.ic_shortcut_new_tab, ACTION_NEW_TAB, 0),
                shortcut("new_incognito_tab", context.getString(R.string.new_incognito_tab), R.drawable.ic_shortcut_new_incognito_tab, ACTION_NEW_INCOGNITO_TAB, 1),
            )
        }.onFailure { android.util.Log.w("Ladybird", "Couldn't add the app's shortcuts: ${it.message}") }
    }

    /** Shows the notification for [count] open incognito tabs, or takes it away when there are none. */
    fun showNotification(context: Context, count: Int) {
        val manager = context.getSystemService(NotificationManager::class.java)
        if (count <= 0) {
            manager.cancel(NOTIFICATION_ID)
            return
        }
        if (!manager.areNotificationsEnabled())
            return
        // Made again each time: that renames an existing channel into the language of the phone, and keeps what the user set.
        manager.createNotificationChannel(NotificationChannel(CHANNEL_ID, context.getString(R.string.incognito_channel), NotificationManager.IMPORTANCE_LOW).apply {
            setShowBadge(false)
        })
        val close = PendingIntent.getBroadcast(
            context, 0, Intent(context, IncognitoTabsReceiver::class.java).setAction(ACTION_CLOSE),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val notification = Notification.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_incognito)
            .setContentTitle(context.getString(R.string.close_all_incognito_tabs))
            .setContentText(context.resources.getQuantityString(R.plurals.incognito_tabs_open, count, count))
            .setContentIntent(close)
            .setOngoing(true)
            .setShowWhen(false)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_STATUS)
            // The lock screen doesn't say that incognito tabs are open.
            .setVisibility(Notification.VISIBILITY_SECRET)
            .build()
        runCatching { manager.notify(NOTIFICATION_ID, notification) }
    }
}

/** Receives the tap on the notification. Only the app can reach it (it isn't exported). */
class IncognitoTabsReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != IncognitoTabs.ACTION_CLOSE)
            return
        // The tabs go with the activity. Without it they're gone already, and the notification was left behind,
        // such as when Android ended the app.
        if (!LadybirdActivity.closeIncognitoTabsFromNotification())
            IncognitoTabs.showNotification(context, 0)
    }
}
