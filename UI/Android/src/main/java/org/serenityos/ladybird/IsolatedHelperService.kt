/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Binder
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.util.Log
import java.util.concurrent.Executor

/**
 * An isolated process for one helper of the engine, such as the one that runs a site's pages. Android gives each
 * isolated process a user ID of its own, with no permissions and no access to the app's files, so a helper that a page
 * takes over can't read the app's cookies, passwords or the other sites' pages. The app gives the process a connection
 * to the Hub, and its launcher (IsolatedLauncher.cpp) starts the helper the Hub asks for on it.
 */
class IsolatedHelperService : Service() {
    private val binder = object : Binder() {
        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            if (code != TRANSACTION_START)
                return super.onTransact(code, data, reply, flags)
            // Only the app itself can bind this service, as it isn't exported.
            val connection = data.readFileDescriptor() ?: return false
            val fd = connection.detachFd()
            Thread({ nativeRunLauncher(fd) }, "Launcher").start()
            return true
        }
    }

    override fun onBind(intent: Intent): IBinder = binder

    companion object {
        private const val TAG = "LadybirdIsolated"
        private const val TRANSACTION_START = IBinder.FIRST_CALL_TRANSACTION

        init {
            System.loadLibrary("ladybird_launcher")
        }

        @JvmStatic private external fun nativeRunLauncher(fd: Int)
    }

    /**
     * The isolated processes kept ready for the Hub, which outlive the activity as the Hub does. Each serves one helper,
     * and the process ends with it. All of its work is done on a thread of its own: the UI thread may be waiting for
     * the Hub while the Hub waits for a process, so the connections must reach the Hub without the UI thread.
     */
    class Pool(private val context: Context, private val giveToHub: (Int) -> Unit) {
        private val handler = Handler(HandlerThread("IsolatedPool").apply { start() }.looper)
        private val executor = Executor { handler.post(it) }
        private var nextInstance = 0L
        private var starting = 0
        /** Processes whose connection the Hub has and hasn't used yet. */
        private var ready = 0
        private val connections = mutableSetOf<ServiceConnection>()

        /**
         * Makes processes ready until [SPARE] are, and [extra] more. The Hub takes some while it starts, when the UI
         * thread waits for it and can't be told to make others.
         */
        fun fill(extra: Int = 0) {
            handler.post { fillNow(SPARE + extra) }
        }

        /** The Hub started a helper in one. */
        fun taken() {
            handler.post {
                if (ready > 0)
                    ready--
                fillNow()
            }
        }

        private fun fillNow(count: Int = SPARE) {
            while (ready + starting < count) {
                if (!startOne())
                    break
            }
        }

        private fun startOne(): Boolean {
            val (hubEnd, launcherEnd) = try {
                ParcelFileDescriptor.createSocketPair().let { it[0] to it[1] }
            } catch (e: Exception) {
                Log.w(TAG, "Could not make a connection for an isolated process: $e")
                return false
            }
            starting++
            val connection = object : ServiceConnection {
                var started = false

                override fun onServiceConnected(name: ComponentName, service: IBinder) {
                    if (started)
                        return
                    started = true
                    starting--
                    val data = Parcel.obtain()
                    try {
                        data.writeFileDescriptor(launcherEnd.fileDescriptor)
                        service.transact(TRANSACTION_START, data, null, 0)
                        giveToHub(hubEnd.detachFd())
                        ready++
                    } catch (e: Exception) {
                        Log.w(TAG, "Could not start an isolated process: $e")
                        hubEnd.close()
                        unbind(this)
                    } finally {
                        data.recycle()
                        launcherEnd.close()
                    }
                }

                // The process ends with its helper, or when the Hub doesn't take it. It isn't started again.
                override fun onServiceDisconnected(name: ComponentName) = unbind(this)
                override fun onBindingDied(name: ComponentName) = unbind(this)
                override fun onNullBinding(name: ComponentName) = unbind(this)

                private fun unbind(connection: ServiceConnection) {
                    if (!started) {
                        started = true
                        starting--
                        hubEnd.close()
                        launcherEnd.close()
                    }
                    if (connections.remove(connection))
                        runCatching { context.unbindService(connection) }
                }
            }
            val bound = try {
                // Without BIND_IMPORTANT, Android puts the process in the CPU group of foreground work rather than in
                // that of the app on screen, even while the app is on screen, and a phone may keep the former off its
                // fastest cores or boost it less. The helper is forked from the process and stays in the group it was
                // forked in, so a page would load in a slower group than the Hub and the helpers it starts itself,
                // which are in the app's. In the background, the process still goes where the app goes.
                context.bindIsolatedService(
                    Intent(context, IsolatedHelperService::class.java),
                    Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT,
                    "helper${nextInstance++}",
                    executor,
                    connection,
                )
            } catch (e: Exception) {
                Log.w(TAG, "Could not bind an isolated process: $e")
                false
            }
            if (bound) {
                connections.add(connection)
            } else {
                starting--
                hubEnd.close()
                launcherEnd.close()
            }
            return bound
        }

        companion object {
            /** Enough for a new tab's page and its image decoder. */
            const val SPARE = 2
        }
    }
}
