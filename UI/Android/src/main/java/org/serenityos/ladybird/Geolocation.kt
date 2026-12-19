/**
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.location.LocationRequest
import android.os.SystemClock
import android.os.Build
import android.os.CancellationSignal

/**
 * Android's location, for the sites that the user has let have it. The Hub asks for positions only after the user
 * allowed the site, and the first one asks the user to let the app use the location as well.
 *
 * It goes with the engine, which outlives the activity. Everything happens on the main thread.
 */
class Geolocation(context: Context, private val callbacks: Callbacks) {
    interface Callbacks {
        /** One of the AUTHORIZATION_* values. */
        fun onAuthorizationChanged(authorization: Int)
        /** Latitude, longitude, accuracy, altitude, altitude accuracy, heading and speed, with NaN for none. */
        fun onPosition(id: Long, values: DoubleArray)
        /** One of the ERROR_* types. */
        fun onError(id: Long, type: Int, message: String)
        /** Asks the user to let the app use the location, answered with [onPermissionResult]. False if it can't ask. */
        fun requestPermission(): Boolean
    }

    private val context = context.applicationContext
    private val manager = context.getSystemService(LocationManager::class.java)

    /** Requests and watches that wait for the user to answer whether the app may use the location. */
    private val waitingPositions = mutableSetOf<Long>()
    private val waitingWatches = mutableSetOf<Long>()
    private val positionRequests = mutableMapOf<Long, CancellationSignal>()
    private val watches = mutableMapOf<Long, LocationListener>()
    private var isAskingPermission = false
    /** The user turned the app away. Android may not even ask them again, so the app doesn't until it's restarted. */
    private var deniedThisSession = false
    private var reportedAuthorization = -1

    val authorization: Int
        get() = when {
            hasPermission() -> AUTHORIZATION_AUTHORIZED
            deniedThisSession -> AUTHORIZATION_DENIED
            else -> AUTHORIZATION_NOT_DETERMINED
        }

    fun start() = reportAuthorization()

    /** Tells the Hub if the user changed what the app may do in Android's settings meanwhile. */
    fun refresh() {
        if (reportedAuthorization >= 0)
            reportAuthorization()
    }

    fun requestPosition(id: Long) {
        if (!hasPermission()) {
            waitingPositions.add(id)
            askForPermission()
            return
        }
        fetchPosition(id) { location -> callbacks.onPosition(id, values(location)) }
    }

    fun cancelPositionRequest(id: Long) {
        waitingPositions.remove(id)
        positionRequests.remove(id)?.cancel()
    }

    fun startWatching(id: Long) {
        if (!hasPermission()) {
            waitingWatches.add(id)
            askForPermission()
            return
        }
        startWatch(id)
    }

    fun stopWatching(id: Long) {
        waitingWatches.remove(id)
        positionRequests.remove(id)?.cancel()
        watches.remove(id)?.let { manager.removeUpdates(it) }
    }

    fun onPermissionResult(granted: Boolean) {
        isAskingPermission = false
        if (!granted && !hasPermission())
            deniedThisSession = true
        reportAuthorization()
        val positions = waitingPositions.toList()
        val watching = waitingWatches.toList()
        waitingPositions.clear()
        waitingWatches.clear()
        if (hasPermission()) {
            positions.forEach { requestPosition(it) }
            watching.forEach { startWatch(it) }
        } else {
            (positions + watching).forEach { callbacks.onError(it, ERROR_PERMISSION_DENIED, "Vedalia isn't allowed to use the location") }
        }
    }

    private fun askForPermission() {
        if (isAskingPermission)
            return
        if (!deniedThisSession && callbacks.requestPermission()) {
            isAskingPermission = true
            return
        }
        onPermissionResult(false)
    }

    private fun reportAuthorization() {
        val current = authorization
        if (current == reportedAuthorization)
            return
        reportedAuthorization = current
        callbacks.onAuthorizationChanged(current)
    }

    private fun hasPermission() =
        context.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED ||
            context.checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION) == PackageManager.PERMISSION_GRANTED

    /** Android's fused location where there is one, else the network's, which finds a place indoors, else GPS. */
    private fun provider(): String? {
        val enabled = manager.getProviders(true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && LocationManager.FUSED_PROVIDER in enabled)
            return LocationManager.FUSED_PROVIDER
        return listOf(LocationManager.NETWORK_PROVIDER, LocationManager.GPS_PROVIDER).firstOrNull { it in enabled }
    }

    private fun unavailableReason(): String? = when {
        !manager.isLocationEnabled -> "Location is turned off on this device"
        provider() == null -> "This device has no location provider that's turned on"
        else -> null
    }

    @SuppressLint("MissingPermission") // Only called with the permission.
    private fun fetchPosition(id: Long, onLocation: (Location) -> Unit) {
        unavailableReason()?.let {
            callbacks.onError(id, ERROR_POSITION_UNAVAILABLE, it)
            return
        }
        val provider = provider()!!
        // A position from the last minute or so is as good as a new one, and comes at once.
        recentLocation()?.let {
            onLocation(it)
            return
        }
        val signal = CancellationSignal()
        positionRequests[id] = signal
        val consumer = java.util.function.Consumer<Location?> { location ->
            if (positionRequests.remove(id) == null)
                return@Consumer
            if (location == null)
                callbacks.onError(id, ERROR_POSITION_UNAVAILABLE, "The device couldn't find its location")
            else
                onLocation(location)
        }
        // NB: The fused provider's balanced quality only asks the network, which can't place a device that has only GPS.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
            manager.getCurrentLocation(provider, highAccuracyRequest(0), signal, context.mainExecutor, consumer)
        else
            manager.getCurrentLocation(provider, signal, context.mainExecutor, consumer)
    }

    @SuppressLint("MissingPermission") // Only called with the permission.
    private fun recentLocation(): Location? = manager.getProviders(true)
        .mapNotNull { runCatching { manager.getLastKnownLocation(it) }.getOrNull() }
        .filter { SystemClock.elapsedRealtimeNanos() - it.elapsedRealtimeNanos < RECENT_NANOS }
        .minByOrNull { if (it.hasAccuracy()) it.accuracy else Float.MAX_VALUE }

    @androidx.annotation.RequiresApi(Build.VERSION_CODES.S)
    private fun highAccuracyRequest(intervalMillis: Long) =
        LocationRequest.Builder(intervalMillis).setQuality(LocationRequest.QUALITY_HIGH_ACCURACY).build()

    @SuppressLint("MissingPermission") // Only called with the permission.
    private fun startWatch(id: Long) {
        unavailableReason()?.let {
            callbacks.onError(id, ERROR_POSITION_UNAVAILABLE, it)
            return
        }
        val listener = LocationListener { location -> callbacks.onPosition(id, values(location)) }
        watches[id] = listener
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
            manager.requestLocationUpdates(provider()!!, highAccuracyRequest(WATCH_INTERVAL_MILLIS), context.mainExecutor, listener)
        else
            manager.requestLocationUpdates(provider()!!, WATCH_INTERVAL_MILLIS, 0f, context.mainExecutor, listener)
        // Updates can take a while to start, so the first position comes as for a single request.
        fetchPosition(id) { location ->
            if (watches[id] === listener)
                callbacks.onPosition(id, values(location))
        }
    }

    private fun values(location: Location) = doubleArrayOf(
        location.latitude,
        location.longitude,
        if (location.hasAccuracy()) location.accuracy.toDouble() else UNKNOWN_ACCURACY_METERS,
        if (location.hasAltitude()) location.altitude else Double.NaN,
        if (location.hasVerticalAccuracy()) location.verticalAccuracyMeters.toDouble() else Double.NaN,
        if (location.hasBearing() && location.hasSpeed() && location.speed > 0) location.bearing.toDouble() else Double.NaN,
        if (location.hasSpeed()) location.speed.toDouble() else Double.NaN,
    )

    companion object {
        // Core::GeolocationAuthorization and Core::GeolocationError::Type.
        const val AUTHORIZATION_NOT_DETERMINED = 0
        const val AUTHORIZATION_AUTHORIZED = 1
        const val AUTHORIZATION_DENIED = 2
        const val ERROR_PERMISSION_DENIED = 0
        const val ERROR_POSITION_UNAVAILABLE = 1

        // AndroidApplication::GeolocationRequest.
        const val REQUEST_START = 0
        const val REQUEST_POSITION = 1
        const val REQUEST_CANCEL_POSITION = 2
        const val REQUEST_WATCH = 3
        const val REQUEST_STOP_WATCHING = 4

        private const val WATCH_INTERVAL_MILLIS = 1000L
        private const val UNKNOWN_ACCURACY_METERS = 1000.0
        private const val RECENT_NANOS = 90_000_000_000L
    }
}
