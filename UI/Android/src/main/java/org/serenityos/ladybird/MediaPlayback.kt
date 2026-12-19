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
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.Log

/**
 * What plays in the tabs, for Android: a media session, which gives the lock screen, the notification shade, headphones
 * and other devices controls for it, and a notification that MediaPlaybackService shows. While something plays, that
 * service runs in the foreground, so that Android doesn't stop the app, and with it the sound, once it's out of sight.
 *
 * The engine picks what plays now: the page that last started playing. It goes with the engine, which outlives the
 * activity. Everything happens on the main thread.
 */
class MediaPlayback(context: Context, private val onAction: (action: Int, seekOffset: Double, seekTime: Double) -> Unit) {
    /** What plays now, as the engine tells it. Bit n of [actions] is the page's MediaSessionAction with the value n. */
    class State(
        val title: String,
        val artist: String,
        val album: String,
        val artwork: Bitmap?,
        val playing: Boolean,
        /** -1 if it has no end, such as a live stream, or the page doesn't say. */
        val durationMs: Long,
        val positionMs: Long,
        val rate: Float,
        val actions: Int,
    ) {
        fun supports(action: Int) = actions and (1 shl action) != 0
    }

    private val context = context.applicationContext
    private val session = MediaSession(this.context, "Ladybird")

    var state: State? = null
        private set

    /** The user swiped the notification away while nothing played. It comes back when something plays again. */
    var isNotificationDismissed = false

    init {
        session.setCallback(object : MediaSession.Callback() {
            override fun onPlay() = act(PLAY)
            override fun onPause() = act(PAUSE)
            override fun onStop() = act(if (state?.supports(STOP) == true) STOP else PAUSE)
            override fun onSkipToNext() = act(NEXT_TRACK)
            override fun onSkipToPrevious() = act(PREVIOUS_TRACK)
            override fun onFastForward() = act(SEEK_FORWARD)
            override fun onRewind() = act(SEEK_BACKWARD)
            override fun onSeekTo(pos: Long) = act(SEEK_TO, seekTime = pos / 1000.0)
        }, Handler(Looper.getMainLooper()))
        session.setSessionActivity(openAppIntent())
    }

    fun act(action: Int, seekOffset: Double = Double.NaN, seekTime: Double = Double.NaN) {
        if (state?.supports(action) == true)
            onAction(action, seekOffset, seekTime)
    }

    fun update(newState: State?) {
        state = newState
        if (newState == null) {
            session.setPlaybackState(PlaybackState.Builder().setState(PlaybackState.STATE_NONE, 0, 0f).build())
            session.isActive = false
            MediaPlaybackService.stateChanged(context)
            return
        }
        if (newState.playing)
            isNotificationDismissed = false

        session.setMetadata(MediaMetadata.Builder().apply {
            putString(MediaMetadata.METADATA_KEY_TITLE, newState.title)
            putString(MediaMetadata.METADATA_KEY_ARTIST, newState.artist)
            putString(MediaMetadata.METADATA_KEY_ALBUM, newState.album)
            if (newState.durationMs >= 0)
                putLong(MediaMetadata.METADATA_KEY_DURATION, newState.durationMs)
            newState.artwork?.let { putBitmap(MediaMetadata.METADATA_KEY_ART, it) }
        }.build())

        var actions = 0L
        if (newState.supports(PLAY) || newState.supports(PAUSE))
            actions = actions or PlaybackState.ACTION_PLAY_PAUSE
        if (newState.supports(PLAY))
            actions = actions or PlaybackState.ACTION_PLAY
        if (newState.supports(PAUSE))
            actions = actions or PlaybackState.ACTION_PAUSE
        if (newState.supports(STOP) || newState.supports(PAUSE))
            actions = actions or PlaybackState.ACTION_STOP
        if (newState.supports(NEXT_TRACK))
            actions = actions or PlaybackState.ACTION_SKIP_TO_NEXT
        if (newState.supports(PREVIOUS_TRACK))
            actions = actions or PlaybackState.ACTION_SKIP_TO_PREVIOUS
        if (newState.supports(SEEK_FORWARD))
            actions = actions or PlaybackState.ACTION_FAST_FORWARD
        if (newState.supports(SEEK_BACKWARD))
            actions = actions or PlaybackState.ACTION_REWIND
        if (newState.supports(SEEK_TO) && newState.durationMs >= 0)
            actions = actions or PlaybackState.ACTION_SEEK_TO
        session.setPlaybackState(PlaybackState.Builder()
            .setActions(actions)
            .setState(if (newState.playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
                newState.positionMs, if (newState.playing) newState.rate else 0f, SystemClock.elapsedRealtime())
            .build())
        session.isActive = true
        MediaPlaybackService.stateChanged(context)
    }

    /** Stops for good, as the tabs have gone. */
    fun release() {
        update(null)
        session.release()
    }

    /** The notification for what plays now. Android 13 and later make its controls from the session instead. */
    fun notification(state: State): Notification {
        createChannel(context)
        val controls = mutableListOf<Notification.Action>()
        fun control(icon: Int, title: String, action: Int) {
            controls.add(Notification.Action.Builder(Icon.createWithResource(context, icon), title, MediaPlaybackService.actionIntent(context, action)).build())
        }
        if (state.supports(PREVIOUS_TRACK))
            control(android.R.drawable.ic_media_previous, context.getString(R.string.media_previous), PREVIOUS_TRACK)
        if (state.playing)
            control(android.R.drawable.ic_media_pause, context.getString(R.string.pause), PAUSE)
        else
            control(android.R.drawable.ic_media_play, context.getString(R.string.play), PLAY)
        if (state.supports(NEXT_TRACK))
            control(android.R.drawable.ic_media_next, context.getString(R.string.media_next), NEXT_TRACK)

        return Notification.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_play_circle)
            .setContentTitle(state.title)
            .setContentText(state.artist.ifEmpty { state.album })
            .setLargeIcon(state.artwork)
            .setContentIntent(openAppIntent())
            .setDeleteIntent(MediaPlaybackService.actionIntent(context, MediaPlaybackService.DISMISSED))
            .setOngoing(state.playing)
            .setShowWhen(false)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .apply { controls.forEach { addAction(it) } }
            .setStyle(Notification.MediaStyle()
                .setMediaSession(session.sessionToken)
                .setShowActionsInCompactView(*controls.indices.toList().toIntArray()))
            .build()
    }

    private fun openAppIntent(): PendingIntent {
        val intent = Intent(context, LadybirdActivity::class.java)
            .setAction(Intent.ACTION_MAIN)
            .addCategory(Intent.CATEGORY_LAUNCHER)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    companion object {
        // Web::Bindings::MediaSessionAction.
        const val PLAY = 0
        const val PAUSE = 1
        const val SEEK_BACKWARD = 2
        const val SEEK_FORWARD = 3
        const val PREVIOUS_TRACK = 4
        const val NEXT_TRACK = 5
        const val STOP = 7
        const val SEEK_TO = 8

        const val CHANNEL_ID = "media"

        fun createChannel(context: Context) {
            val manager = context.getSystemService(NotificationManager::class.java)
            // Made again each time: that renames an existing channel into the language of the phone, and keeps what the user set.
            manager.createNotificationChannel(NotificationChannel(CHANNEL_ID, context.getString(R.string.media_channel), NotificationManager.IMPORTANCE_LOW).apply {
                setShowBadge(false)
            })
        }

        /** The one that goes with the engine, once something has played. */
        var shared: MediaPlayback? = null
    }
}

/**
 * Keeps the app running while media plays in a tab, and shows the notification of what plays. It's in the foreground
 * while something plays, and keeps the notification, which can then be swiped away, while it's paused.
 */
class MediaPlaybackService : Service() {
    private var isForeground = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val playback = MediaPlayback.shared
        when (val action = intent?.getIntExtra(EXTRA_ACTION, NO_ACTION) ?: NO_ACTION) {
            NO_ACTION -> {}
            DISMISSED -> playback?.isNotificationDismissed = true
            else -> playback?.act(action)
        }
        // Started with startForegroundService(), which Android expects to be answered by startForeground().
        val mustStartForeground = intent?.getBooleanExtra(EXTRA_FOREGROUND, false) == true
        refresh(mustStartForeground)
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        if (instance === this)
            instance = null
        super.onDestroy()
    }

    private fun refresh(mustStartForeground: Boolean = false) {
        val manager = getSystemService(NotificationManager::class.java)
        val playback = MediaPlayback.shared
        val state = playback?.state
        if (state == null) {
            if (mustStartForeground) {
                MediaPlayback.createChannel(this)
                startForegroundFor(Notification.Builder(this, MediaPlayback.CHANNEL_ID).setSmallIcon(R.drawable.ic_play_circle).build())
            }
            stopForeground(STOP_FOREGROUND_REMOVE)
            manager.cancel(NOTIFICATION_ID)
            isForeground = false
            stopSelf()
            return
        }
        val notification = playback.notification(state)
        if (state.playing || mustStartForeground)
            startForegroundFor(notification)
        if (!state.playing) {
            if (isForeground) {
                // The notification stays, and can be swiped away.
                stopForeground(STOP_FOREGROUND_DETACH)
                isForeground = false
            }
            if (playback.isNotificationDismissed)
                manager.cancel(NOTIFICATION_ID)
            else
                manager.notify(NOTIFICATION_ID, notification)
        }
    }

    private fun startForegroundFor(notification: Notification) {
        try {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
            isForeground = true
        } catch (e: Exception) {
            // Android refuses when the app is out of sight, unless the user has just used it. The sound plays on while
            // Android lets it.
            Log.w(TAG, "Can't keep playing in the background: ${e.message}")
            getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification)
        }
    }

    companion object {
        private const val TAG = "Ladybird"
        private const val NOTIFICATION_ID = 0x6d656469
        private const val EXTRA_ACTION = "org.serenityos.ladybird.MEDIA_ACTION"
        private const val EXTRA_FOREGROUND = "org.serenityos.ladybird.MEDIA_FOREGROUND"
        private const val NO_ACTION = -1
        const val DISMISSED = -2

        private var instance: MediaPlaybackService? = null

        /** Shows what plays now, and starts the service when something starts playing. */
        fun stateChanged(context: Context) {
            instance?.let {
                it.refresh()
                return
            }
            val state = MediaPlayback.shared?.state
            // Android may have stopped the service while nothing played, which leaves its notification.
            if (state == null)
                context.getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
            if (state?.playing != true)
                return
            try {
                context.startForegroundService(Intent(context, MediaPlaybackService::class.java).putExtra(EXTRA_FOREGROUND, true))
            } catch (e: Exception) {
                // As in startForegroundFor().
                Log.w(TAG, "Can't keep playing in the background: ${e.message}")
            }
        }

        fun actionIntent(context: Context, action: Int): PendingIntent {
            val intent = Intent(context, MediaPlaybackService::class.java).putExtra(EXTRA_ACTION, action)
            return PendingIntent.getService(context, action + 16, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        }
    }
}
