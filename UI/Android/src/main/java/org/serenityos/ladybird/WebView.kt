/**
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Rect
import android.graphics.PixelFormat
import android.hardware.SensorManager
import android.os.Build
import android.os.SystemClock
import android.text.InputType
import android.util.SparseArray
import android.view.GestureDetector
import android.view.ActionMode
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.Menu
import android.view.MenuItem
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewStructure
import android.view.WindowManager
import android.view.autofill.AutofillValue
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.ln
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt

/** Receives page events for one WebView. Implemented by Tab. */
interface WebViewClient {
    fun onLoadStart(url: String, isRedirect: Boolean)
    fun onLoadFinish(url: String, isErrorPage: Boolean)
    fun onUrlChange(url: String)
    fun onTitleChange(title: String)
    fun onFaviconChange(favicon: Bitmap)
    fun onNavigationButtonsStateChanged(back: Boolean, forward: Boolean)
    fun onThemeColorChange(color: Int)
    /** The color of the page's canvas, which shows under the status bar above the top of the page. */
    fun onPageBackgroundColorChange(color: Int)
    /** Opaque when the page has a bar pinned to the top, transparent otherwise. */
    fun onTopBarColorChange(color: Int)
    fun onAddressBarVisibilityChange(visible: Boolean)
    /** The finger pulls down a page that is scrolled to its top, by this share of the distance that refreshes it. */
    fun onPullToRefresh(progress: Float)
    /** The pull ended, refreshing the page if it went far enough. */
    fun onPullToRefreshEnd(refresh: Boolean)
    fun onNewWebView(activate: Boolean, pageIndex: Long): String?
    fun onCloseRequested()
    fun onActivateRequested()
    fun onContextMenu(kind: Int, url: String?, x: Int, y: Int, hasImage: Boolean)
    fun onRequestAlert(message: String)
    fun onRequestConfirm(message: String)
    fun onRequestPrompt(message: String, default: String)
    fun onRequestSelectDropdown(labels: Array<String>, ids: IntArray, enabled: BooleanArray, selectedIndex: Int)
    /** MIME types, which can end in a wildcard, or extensions such as .pdf; none for any file. */
    /** An answer names the picker that it is from, so that a page never gets one meant for another. */
    fun onRequestFilePicker(pickerId: Long, types: Array<String>, multiple: Boolean)
    fun onRequestColorPicker(pickerId: Long, color: Int)
    /** For an input of type date, month, week, time or datetime-local, with values in the forms HTML gives them. */
    fun onRequestDatePicker(pickerId: Long, type: String, value: String, minimum: String, maximum: String)
    /** The page that asked for the picker is gone. */
    fun onWithdrawColorPicker()
    fun onWithdrawDatePicker()
    fun onRequestPermission(answerId: Long, permission: Int, origin: String, systemDenied: Boolean)
    /** The prompt of [onRequestPermission] is no longer wanted, as when the page went away. */
    fun onCancelPermissionPrompt()
    /** A passkey sign-in or sign-up asks the user to choose one of the options, answered with the index or -1. */
    fun onRequestPasskeyChoice(answerId: Long, kind: Int, rpId: String, options: Array<String>)
    /** The prompt of [onRequestPasskeyChoice] is no longer wanted. */
    fun onDismissPasskeyPrompt()
    fun onWebContentCrashed()
    fun onDiscardRequested()
    fun onFindInPageResult(currentIndex: Int, totalMatches: Int)
    /** The page asks for the window to fill the screen, as for a video, or is done with that. */
    fun onFullscreenWindow(enter: Boolean)
    fun onFullScreenshot(requestId: Long, path: String?)
    /** The user wants to look up text that they selected in the page. */
    fun onSearchText(text: String)
    fun onPageContent(requestId: Long, url: String?, manifestUrl: String?, title: String?, html: String?)
    fun onTranslationStateChange(state: Tab.TranslationState)
}

/**
 * Shows one page and turns touch and keyboard input into touch, mouse, wheel and key events.
 */
// FIXME: This should (eventually) implement NestedScrollingChild3 and ScrollingView
//
// Frames are presented by native code as soon as the Compositor finishes them, so drawing a page involves no Java code
// and no Bitmap. One that the GPU painted is handed to the system's compositor as it is, in a layer over this SurfaceView,
// and any other is copied into the SurfaceView's own buffer.
class WebView(context: Context) : SurfaceView(context), SurfaceHolder.Callback {
    val impl = WebViewImplementation(this)
    var client: WebViewClient? = null
    private var surface: Surface? = null
    /** The size of the surface, known before the view is on screen (see [presize]). */
    private var pageWidth = 0
    private var surfaceHeight = 0
    private val pageHeight get() = (surfaceHeight - toolbarInset).coerceAtLeast(1)

    /** The space reserved for the address bar in the page layout. The surface keeps its full height. */
    var toolbarInset = 0
        set(value) {
            if (field == value)
                return
            field = value
            pushViewport()
        }

    /** Frames for the shorter viewport may still arrive after the address bar asks the page to expand. */
    var onNextFullSizeFrame: (() -> Unit)? = null

    /**
     * How many device pixels at the top of the view bars of the UI cover, such as the status bar, as in Safari: the
     * page's viewport starts below them, and what the page scrolls past goes on under them, where they show it through.
     */
    var shownAboveViewport = 0
        set(value) {
            val height = value.coerceAtLeast(0)
            if (field == height)
                return
            field = height
            pushViewport()
        }

    var isFocusedEditable = false
        private set
    /** The type attribute of the focused input element, or empty for other editable elements. */
    private var focusedInputType = ""
    /** When the user last touched the page or pressed a key in it (SystemClock.uptimeMillis()), or 0. */
    private var lastUserInputAt = 0L

    val autofill = PageAutofill(this)

    /** Whether the page is scrolled to its top, as the engine reports it. A pull down from there refreshes the page. */
    var isScrolledToTop = true

    /** Incognito pages ask the keyboard not to learn from what is typed. */
    var isIncognito = false

    init {
        isFocusable = true
        isFocusableInTouchMode = true
        // The framework would otherwise grey out the whole page while it has focus.
        defaultFocusHighlightEnabled = false
        importantForAutofill = IMPORTANT_FOR_AUTOFILL_YES
        holder.setFormat(PixelFormat.RGBA_8888)
        holder.addCallback(this)
    }

    fun initialize(isPrivate: Boolean, existingViewId: Long = -1) {
        impl.initialize(isPrivate, existingViewId)
        pushGeometry()
        surface?.let { impl.setSurface(it) }
    }

    fun dispose() {
        onNextFullSizeFrame = null
        horizontalDrag?.cancel()
        removeCallbacks(stopPreferringFastRefresh)
        scrollGestureActive = false
        mayBeFlinging = false
        if (impl.isInitialized)
            impl.setSurface(null)
        impl.dispose()
    }

    // --- SurfaceHolder.Callback: the window native code presents into. It goes away while the view is detached
    // (e.g. its tab is in the background) and comes back when it's shown again. ---

    override fun surfaceCreated(holder: SurfaceHolder) {
        val newSurface = holder.surface
        surface = newSurface
        if (impl.isInitialized)
            impl.setSurface(newSurface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        // NB: Native code stops using the window before this returns, as the SurfaceView requires.
        if (impl.isInitialized)
            impl.setSurface(null)
        surface = null
        removeCallbacks(stopPreferringFastRefresh)
        prefersFastRefresh = false
    }

    fun loadURL(url: String) = impl.loadURL(url)

    /**
     * The page's zoom level, asked for each time, as it changes with the site and the settings as well as with the menu's
     * buttons. Scrolls don't scale by it: the engine takes their deltas in unzoomed CSS pixels.
     */
    val currentZoom get() = if (impl.isInitialized) impl.zoomLevel().takeIf { it > 0f } ?: 1f else 1f

    fun zoom(direction: Int): Float = impl.zoom(direction)

    /** Frames received from WebContent. */
    var framesReceived = 0L
        private set

    /** Called by the native view when a new frame is ready (native code has already presented it). */
    fun onFrameReady(fillsSurface: Boolean) {
        ++framesReceived
        lastFrameAt = SystemClock.uptimeMillis()
        (client as? Tab)?.onFrameForTiming()
        if (fillsSurface) {
            val action = onNextFullSizeFrame ?: return
            onNextFullSizeFrame = null
            action()
        }
    }

    /** What the compositor last said of the page's layers while the developer tools showed them, for the overlay. */
    var compositorLayers = ""
        private set

    fun onCompositorLayersChange(description: String) {
        compositorLayers = description
    }

    fun takeTimesOfShownFrames(): LongArray = if (impl.isInitialized) impl.takeTimesOfShownFrames() else LongArray(0)

    fun resetCompositorLayerRasterCounts() {
        if (impl.isInitialized)
            impl.resetCompositorLayerRasterCounts()
    }

    /**
     * Gives the page its size before the view is on screen, so a tab opened in the background
     * lays out and paints at the size it will be shown at.
     */
    fun presize(w: Int, h: Int) {
        if (w <= 0 || h <= 0 || (pageWidth == w && surfaceHeight == h))
            return
        pageWidth = w
        surfaceHeight = h
        pushGeometry()
    }

    /** A scaled-down copy of the page, for the tab switcher. */
    fun captureThumbnail(maxWidth: Int): Bitmap? {
        if (!impl.isInitialized || pageWidth <= 0 || surfaceHeight <= 0)
            return null
        val thumbnailHeight = (pageHeight * maxWidth.toFloat() / pageWidth).roundToInt().coerceAtLeast(1)
        // NB: The frame on screen may be in a layer of the system's compositor, which only native code can read.
        val full = Bitmap.createBitmap(pageWidth, pageHeight, Bitmap.Config.ARGB_8888)
        impl.drawIntoBitmap(full)
        val scaled = Bitmap.createScaledBitmap(full, maxWidth, thumbnailHeight, true)
        if (scaled !== full)
            full.recycle()
        return scaled
    }

    fun onFocusedEditableChange(editable: Boolean, inputType: String) {
        isFocusedEditable = editable
        focusedInputType = inputType
        val imm = context.getSystemService(InputMethodManager::class.java)
        if (editable) {
            requestFocus()
            imm.restartInput(this)
            // Only a field that the user focused brings up the keyboard, as in Chrome: one that the page focused by itself,
            // such as with autofocus, waits for a tap, rather than cover the page as it loads.
            if (SystemClock.uptimeMillis() - lastUserInputAt < USER_FOCUS_WINDOW_MS)
                imm.showSoftInput(this, 0)
            // The keyboard may have been there for the summary's panel, and is for the page now.
            requestApplyInsets()
        } else if (hasFocus()) {
            imm.hideSoftInputFromWindow(windowToken, 0)
        }
    }

    // --- Touch input ---

    // The resources of the activity that shows the view, which may not be the one that it was made in.
    private val density get() = context.resources.displayMetrics.density

    /**
     * Lays the page out as wide as the window of a desktop browser, and fits it to the view, as "Desktop site" does in
     * Chrome. Pages that the engine laid out for a phone's width then show as they do on a computer.
     */
    var desktopLayout = false
        set(value) {
            if (field == value)
                return
            field = value
            pushGeometry()
        }

    /** Device pixels per CSS pixel at the zoom level 1: the screen's, or less for [desktopLayout]. */
    private fun pageDensity(): Float {
        if (!desktopLayout || pageWidth <= 0)
            return density
        return min(density, pageWidth / DESKTOP_LAYOUT_WIDTH)
    }

    private var wheelRemainderX = 0f
    private var wheelRemainderY = 0f
    private val touchScroll = TouchScroll()
    /** Set while a touch scroll gesture is open in the Compositor, which it ends when the finger lifts. */
    private var scrollGestureActive = false
    /** When the finger was where the last step of the touch scroll gesture moved the page to, in [System.nanoTime]. */
    private var lastScrollStepTime = 0L

    /**
     * Set while the finger pulls down a page from its top. The Compositor stretches the page past its top as Safari does,
     * and an indicator in the gap above it refreshes the page if the finger lifts once the gap is wide enough for it.
     */
    private var pulling = false
    /** How far the finger pulled the page down since it was at its top, less how far it went back up, in device pixels. */
    private var pullDistance = 0f
    private val pullThreshold get() = PULL_TO_REFRESH_DISTANCE_DP * density
    private var pullReachesThreshold = false

    /**
     * Whether the touch scroll gesture goes to the page itself, as the Compositor routed it, rather than to a frame or a box
     * in the page that the finger scrolls instead, such as the article that Google News shows in a frame. Only a pull of the
     * page itself shows and refreshes. Null until the Compositor says, which a page that listens for wheel events can hold up.
     */
    private var gestureGoesToThePage: Boolean? = null
    /** Set while a pull that the finger let go of far enough waits to hear whether it pulled the page itself. */
    private var pullAwaitsRoute = false
    private val giveUpPullAwaitingRoute = Runnable { endPull(false) }

    /**
     * How far the Compositor stretches the page past its top for a pull of the distance, as UIKit does: by less and less the
     * further the finger pulls, and never by the height of the viewport, which starts below the bars of the UI.
     */
    private fun stretchOfPull(distance: Float): Float {
        if (distance <= 0f || surfaceHeight <= 0)
            return 0f
        val height = (pageHeight - shownAboveViewport.coerceIn(0, pageHeight - 1)).toFloat()
        return (1f - 1f / (distance * RUBBER_BAND_COEFFICIENT / height + 1f)) * height
    }

    private fun pullBy(distance: Float) {
        pullDistance += distance
        showPull()
    }

    private fun showPull() {
        if (gestureGoesToThePage != true)
            return
        val progress = stretchOfPull(pullDistance) / pullThreshold
        client?.onPullToRefresh(progress)
        // The phone ticks once the page is pulled far enough to refresh, as iPhones do.
        val reachesThreshold = progress >= 1f
        if (reachesThreshold && !pullReachesThreshold)
            performHapticFeedback(if (Build.VERSION.SDK_INT >= 34) HapticFeedbackConstants.GESTURE_THRESHOLD_ACTIVATE else HapticFeedbackConstants.CONTEXT_CLICK)
        pullReachesThreshold = reachesThreshold
    }

    /** The finger lifted, or let go of the page otherwise. A pull of the page itself that went far enough refreshes it. */
    private fun releasePull(lifted: Boolean) {
        if (!pulling || pullAwaitsRoute)
            return
        val farEnough = lifted && stretchOfPull(pullDistance) >= pullThreshold
        when (gestureGoesToThePage) {
            true -> endPull(farEnough)
            false -> endPull(false)
            null -> {
                if (!farEnough) {
                    endPull(false)
                    return
                }
                // The Compositor may yet tell, as it handles the end of the gesture that went to it just before.
                pullAwaitsRoute = true
                postDelayed(giveUpPullAwaitingRoute, LONGEST_WAIT_FOR_SCROLL_GESTURE_ROUTE_MS)
            }
        }
    }

    /** The Compositor routed the touch scroll gesture to the page itself, or else to a frame or a box in it. */
    fun onScrollGestureRoute(goesToThePage: Boolean) {
        gestureGoesToThePage = goesToThePage
        if (!pulling)
            return
        if (!goesToThePage) {
            endPull(false)
            return
        }
        showPull()
        if (pullAwaitsRoute)
            endPull(stretchOfPull(pullDistance) >= pullThreshold)
    }

    private fun endPull(refresh: Boolean) {
        removeCallbacks(giveUpPullAwaitingRoute)
        pullAwaitsRoute = false
        if (!pulling)
            return
        pulling = false
        pullReachesThreshold = false
        client?.onPullToRefreshEnd(refresh)
    }

    // A flick keeps scrolling the page, which glides on and slows down as it does in Safari. The Compositor does that by
    // itself, in step with the frames that it draws, so that no step of it has to get there from here in time for its frame.

    /** Set from a flick to the next touch, as only the Compositor knows whether the page still scrolls on. */
    private var mayBeFlinging = false

    // Only the Compositor knows how fast the page still scrolls on, but this view can tell well enough from the flick that it
    // sent, as the Compositor's flings slow down as UIKit's do (see LibCompositing's scroll_fling.rs).

    /** The velocity that the last flick sent the page off with, as the Compositor speeds it up, in CSS pixels per second. */
    private var flingVelocityX = 0.0
    private var flingVelocityY = 0.0
    private var flungAt = 0L
    /** The velocity of the fling that the finger stopped as it touched the page, and when. A flick soon after it goes faster. */
    private var stoppedFlingVelocityX = 0.0
    private var stoppedFlingVelocityY = 0.0
    private var stoppedFlingAt = 0L
    /** Set while the finger is on a page that it stopped scrolling on from a flick: it only stops it, as in Safari. */
    private var touchStoppedFling = false
    /** When the view last showed a new frame (SystemClock.uptimeMillis()), as it does for every step of a fling. */
    private var lastFrameAt = 0L

    private fun flingSpeedShareAt(time: Long) = FLING_SPEED_SHARE_KEPT_PER_MS.pow((time - flungAt).coerceAtLeast(0L).toDouble())

    /**
     * Notes the fling that a finger stops as it touches the page, if the page may still scroll on from a flick: it does as
     * long as it shows new frames, as a fling that ran into an edge stopped there. A page that still visibly scrolls only
     * stops under the finger: lifting it right away clicks nothing, and holding it selects nothing.
     */
    private fun noteFlingStoppedBy(event: MotionEvent) {
        touchStoppedFling = false
        if (!mayBeFlinging || event.eventTime - lastFrameAt > LONGEST_FRAME_GAP_OF_A_FLING_MS)
            return
        val share = flingSpeedShareAt(event.eventTime)
        if (hypot(flingVelocityX, flingVelocityY) * share <= SLOWEST_FLING_SPEED)
            return
        stoppedFlingVelocityX = flingVelocityX * share
        stoppedFlingVelocityY = flingVelocityY * share
        stoppedFlingAt = event.eventTime
        touchStoppedFling = hypot(stoppedFlingVelocityX, stoppedFlingVelocityY) >= TAP_STOPS_FLING_SPEED
    }

    /**
     * Notes the velocity that a flick sends the page off with, in CSS pixels per second. A flick soon after the finger
     * stopped a fast fling that went the same way gets more of its speed the faster it went, as the Compositor gives it.
     * The display stays fast for as long as the fling may scroll the page.
     */
    private fun noteFling(velocityX: Float, velocityY: Float, time: Long) {
        var x = velocityX.toDouble()
        var y = velocityY.toDouble()
        val stoppedSpeed = hypot(stoppedFlingVelocityX, stoppedFlingVelocityY)
        if (time - stoppedFlingAt <= LONGEST_BOOST_DELAY_MS
            && stoppedSpeed >= SLOWEST_BOOSTED_FLING_SPEED
            && hypot(x, y) >= SLOWEST_BOOSTING_FLICK_SPEED
            && x * stoppedFlingVelocityX + y * stoppedFlingVelocityY > 0
        ) {
            val carriedSpeed = min(CARRIED_SPEED_FACTOR * stoppedSpeed.pow(CARRIED_SPEED_EXPONENT), FASTEST_FLING_SPEED)
            if (velocityX != 0f)
                x += stoppedFlingVelocityX * carriedSpeed / stoppedSpeed
            if (velocityY != 0f)
                y += stoppedFlingVelocityY * carriedSpeed / stoppedSpeed
        }
        stoppedFlingVelocityX = 0.0
        stoppedFlingVelocityY = 0.0
        val speed = hypot(x, y)
        val cappedSpeed = min(speed, FASTEST_FLING_SPEED)
        flingVelocityX = if (speed > 0) x * cappedSpeed / speed else 0.0
        flingVelocityY = if (speed > 0) y * cappedSpeed / speed else 0.0
        flungAt = time
        val flingMs = if (cappedSpeed > SLOWEST_FLING_SPEED) ln(cappedSpeed / SLOWEST_FLING_SPEED) / -ln(FLING_SPEED_SHARE_KEPT_PER_MS) else 0.0
        keepFastRefreshFor(flingMs.toLong() + FAST_REFRESH_AFTER_TOUCH_MS)
    }

    /** How fast a fling slows down, in device pixels per second squared, as OverScroller has it for this screen. */
    private val flingDeceleration
        get() = ViewConfiguration.getScrollFriction() * SensorManager.GRAVITY_EARTH * INCHES_PER_METER * density * 160 * 0.84f

    private fun scrollStepTime(event: MotionEvent) =
        if (Build.VERSION.SDK_INT >= 34) event.eventTimeNanos else event.eventTime * 1_000_000L

    /**
     * Touch scrolls go to the Compositor as the steps of a gesture, in CSS pixels. These are the ones at the zoom level 1:
     * the engine takes the zoom level into account.
     */
    private fun sendScrollGestureStep(dx: Float, dy: Float, event: MotionEvent, time: Long = scrollStepTime(event)) {
        val scale = pageDensity()
        // The Compositor routes each gesture afresh.
        if (!scrollGestureActive)
            gestureGoesToThePage = null
        scrollGestureActive = true
        lastScrollStepTime = time
        impl.scrollGestureStep(event.x, event.y, event.rawX, event.rawY, dx / scale, dy / scale)
    }

    private fun sendTouchScrollStep(event: MotionEvent) {
        horizontalDrag?.let {
            it.move(event)
            return
        }
        if (touchScroll.dx == 0f && touchScroll.dy == 0f)
            return
        sendScrollGestureStep(touchScroll.dx, touchScroll.dy, event)
        if (pulling)
            pullBy(-touchScroll.dy)
    }

    /** The finger lifts, with the velocity that it had if that was a flick. */
    private fun endScrollGesture(event: MotionEvent, velocityX: Float = 0f, velocityY: Float = 0f) {
        if (!scrollGestureActive)
            return
        scrollGestureActive = false
        mayBeFlinging = velocityX != 0f || velocityY != 0f
        val scale = pageDensity()
        // The page flies on from where the finger lifted as if the finger went on, from the frame time as of which the frames
        // show the page there, rather than from when the lift reaches the Compositor, which is sooner or later than that.
        // Android has the finger in each frame where it was a little before the frame's time.
        val liftFrameTime = if (mayBeFlinging) lastScrollStepTime + INPUT_RESAMPLE_LATENCY_NS else 0L
        // NB: The page scrolls against the movement of the finger.
        impl.endScrollGesture(event.x, event.y, event.rawX, event.rawY, -velocityX / scale, -velocityY / scale, flingDeceleration / scale, liftFrameTime)
        if (mayBeFlinging)
            noteFling(-velocityX / scale, -velocityY / scale, event.eventTime)
    }

    /** A finger on the page stops a fling, and holds the page until it moves or lifts. */
    private fun holdFling(event: MotionEvent) {
        if (!mayBeFlinging)
            return
        mayBeFlinging = false
        sendScrollGestureStep(0f, 0f, event)
    }

    // The display refreshes as fast as it can while the finger scrolls and while a flick scrolls on. Android otherwise slows
    // it down soon after the last touch, in the middle of a fling, to the rate that it thinks the page needs.
    private var prefersFastRefresh = false
    private var fastRefreshUntil = 0L
    private val stopPreferringFastRefresh = object : Runnable {
        override fun run() {
            // A fling can hit an edge well before its predicted end. Keep the usual grace period after the last frame.
            val remaining = min(fastRefreshUntil, lastFrameAt + FAST_REFRESH_AFTER_TOUCH_MS) - SystemClock.uptimeMillis()
            if (remaining > 0)
                postDelayed(this, remaining)
            else
                preferFastRefresh(false)
        }
    }

    private fun preferFastRefresh(prefer: Boolean) {
        removeCallbacks(stopPreferringFastRefresh)
        if (prefersFastRefresh == prefer)
            return
        val surface = surface?.takeIf { it.isValid } ?: return
        prefersFastRefresh = prefer
        surface.setFrameRate(if (prefer) impl.displayRefreshRate() else 0f, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
    }

    /** Keeps the display fast for a while after the finger lifted, for as long as the page may still move by itself. */
    private fun keepFastRefreshFor(milliseconds: Long) {
        removeCallbacks(stopPreferringFastRefresh)
        fastRefreshUntil = SystemClock.uptimeMillis() + milliseconds
        postDelayed(stopPreferringFastRefresh, min(milliseconds, FAST_REFRESH_AFTER_TOUCH_MS))
    }

    /** Wheel deltas are in CSS pixels at the zoom level 1; finger movement is in device pixels. */
    private fun sendScroll(dx: Float, dy: Float, x: Float, y: Float) {
        val scale = pageDensity()
        wheelRemainderX += dx / scale
        wheelRemainderY += dy / scale
        val wheelX = wheelRemainderX.toInt()
        val wheelY = wheelRemainderY.toInt()
        if (wheelX == 0 && wheelY == 0)
            return
        wheelRemainderX -= wheelX
        wheelRemainderY -= wheelY
        val location = IntArray(2).also { getLocationOnScreen(it) }
        impl.mouseEvent(WebViewImplementation.MOUSE_WHEEL, x, y, x + location[0], y + location[1], WebViewImplementation.BUTTON_NONE, wheelX, wheelY)
    }

    private fun sendClick(event: MotionEvent, button: Int) {
        val x = event.x
        val y = event.y
        impl.mouseEvent(WebViewImplementation.MOUSE_MOVE, x, y, event.rawX, event.rawY, WebViewImplementation.BUTTON_NONE)
        impl.mouseEvent(WebViewImplementation.MOUSE_DOWN, x, y, event.rawX, event.rawY, button)
        impl.mouseEvent(WebViewImplementation.MOUSE_UP, x, y, event.rawX, event.rawY, button)
    }

    // Only a sideways drag asks the page whether it takes the gesture. A vertical drag, even over a gallery
    // that cancels every touch, goes straight to the Compositor. Taps and long presses follow their usual paths.
    private var horizontalDrag: HorizontalDrag? = null

    private fun sendTouch(type: Int, event: MotionEvent) =
        impl.touchDrag(type, event.x, event.y, event.rawX, event.rawY)

    private inner class HorizontalDrag(down: MotionEvent) : Runnable {
        val firstInputId = sendTouch(WebViewImplementation.TOUCH_DOWN, down)
        private var waiting = true
        // The finger may already have left the original scroller when the page answers.
        private var origin: MotionEvent? = MotionEvent.obtainNoHistory(down)
        private var lastStepTime = 0L
        private var lift: MotionEvent? = null
        private var dx = 0f
        private var dy = 0f
        var velocityX = 0f
        var velocityY = 0f

        init {
            postDelayed(this, HORIZONTAL_DRAG_TIMEOUT_MS)
        }

        fun move(event: MotionEvent) {
            sendTouch(WebViewImplementation.TOUCH_MOVE, event)
            if (!waiting)
                return
            dx += touchScroll.dx
            dy += touchScroll.dy
            lastStepTime = scrollStepTime(event)
        }

        // Even a quick flick that ends before the answer can turn a slide. Keep its velocity for a native scroll.
        fun release(event: MotionEvent) {
            if (waiting) {
                lift = MotionEvent.obtainNoHistory(event)
                return
            }
            sendTouch(WebViewImplementation.TOUCH_UP, event)
            horizontalDrag = null
        }

        fun resolve(keepTouch: Boolean) {
            if (!waiting)
                return
            waiting = false
            removeCallbacks(this)
            if (keepTouch) {
                lift?.let { release(it) }
            } else {
                cancelTouch()
                origin?.let {
                    if (dx != 0f || dy != 0f)
                        sendScrollGestureStep(dx, dy, it, lastStepTime)
                }
                lift?.let { endScrollGesture(it, velocityX, velocityY) }
            }
            recycleEvents()
        }

        // A busy renderer cannot hold up scrolling indefinitely.
        override fun run() = resolve(keepTouch = false)

        fun cancel() {
            removeCallbacks(this)
            cancelTouch()
            recycleEvents()
        }

        private fun cancelTouch() {
            // LibWeb uses the contact's last position for touchcancel.
            impl.touchDrag(WebViewImplementation.TOUCH_CANCEL, 0f, 0f, 0f, 0f)
            horizontalDrag = null
        }

        private fun recycleEvents() {
            origin?.recycle()
            origin = null
            lift?.recycle()
            lift = null
        }
    }

    fun onTouchDragHandled(inputId: Long, keepTouch: Boolean) {
        val drag = horizontalDrag ?: return
        if (inputId >= drag.firstInputId)
            drag.resolve(keepTouch)
    }

    private val gestureDetector = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent): Boolean {
            touchScroll.reset()
            holdFling(e)
            // At its top, the page waits to hear whether the finger pulls it down to refresh it.
            if (touchStoppedFling && !isScrolledToTop && abs(stoppedFlingVelocityY) >= abs(stoppedFlingVelocityX))
                touchScroll.catchPage(e.x, e.y, CAUGHT_PAGE_SLOP_DP * density)
            return true
        }

        override fun onSingleTapUp(e: MotionEvent): Boolean {
            endScrollGesture(e)
            // A tap on a page that still scrolled on from a flick only stops it, as in Safari.
            if (touchStoppedFling)
                return true
            requestFocus()
            sendClick(e, WebViewImplementation.BUTTON_PRIMARY)
            // Tapping an input that already has focus doesn't send a focus change, so bring the keyboard back here. The
            // tap moves the caret, or focuses another field of the same type, which sends no focus change either.
            if (isFocusedEditable) {
                resetInputMethod()
                context.getSystemService(InputMethodManager::class.java).showSoftInput(this@WebView, 0)
            }
            return true
        }

        override fun onScroll(e1: MotionEvent?, e2: MotionEvent, distanceX: Float, distanceY: Float): Boolean {
            if (touchScroll.active)
                return true
            if (isScrolledToTop && distanceY < 0 && -distanceY >= abs(distanceX)) {
                pulling = true
                pullDistance = 0f
            }
            val movedCaughtPage = touchScroll.movedCaughtPage
            touchScroll.start(e2.x, e2.y, distanceX, distanceY, ViewConfiguration.get(context).scaledTouchSlop, e2.eventTime, FIRST_SCROLL_STEP_DP * density)
            // The gesture went to what scrolls up and down below the finger. Only another one can go to a carousel there.
            if (touchScroll.startedHorizontally && movedCaughtPage)
                endScrollGesture(e2)
            if (touchScroll.startedHorizontally && e1 != null)
                horizontalDrag = HorizontalDrag(e1)
            sendTouchScrollStep(e2)
            return true
        }

        // The finger lifts with a flick: the gesture ends, and the page scrolls on. A page stretched past an edge springs
        // back instead, as fast as the finger went.
        override fun onFling(e1: MotionEvent?, e2: MotionEvent, velocityX: Float, velocityY: Float): Boolean {
            if (!scrollGestureActive && horizontalDrag == null)
                return false
            // A slow release goes through the normal gesture end below, with no momentum.
            if (!touchScroll.canFling(e2.eventTime, velocityX, velocityY, ViewConfiguration.get(context).scaledMinimumFlingVelocity))
                return true
            val flingX = touchScroll.alongX(velocityX)
            val flingY = touchScroll.alongY(velocityY)
            horizontalDrag?.let {
                it.velocityX = flingX
                it.velocityY = flingY
                return true
            }
            endScrollGesture(e2, flingX, flingY)
            return true
        }

        override fun onLongPress(e: MotionEvent) {
            if (touchScroll.active)
                return
            endScrollGesture(e)
            performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            longPress = Press(e.x, e.y, e.rawX, e.rawY)
            sendClick(e, WebViewImplementation.BUTTON_SECONDARY)
        }
    }).apply {
        // The detector keeps a touch soon after a tap to itself, as the second one of a double tap, unless nothing listens for
        // those. The page wouldn't scroll with a finger that stops a fling with a tap and scrolls on right after it.
        setOnDoubleTapListener(null)
    }

    /** The page moved the caret or the selection: the word that the keyboard was composing no longer applies. */
    private fun resetInputMethod() {
        if (isFocusedEditable)
            context.getSystemService(InputMethodManager::class.java).restartInput(this)
    }

    // --- Selecting text ---
    //
    // A long press on the text of a page selects its word, as a double click does, and moving the finger before it
    // lifts selects more, as dragging the mouse does. Once it lifts, a toolbar offers to copy, share or look up the text.
    // In a text field, the toolbar offers to cut, copy, paste or select all of it instead, as Android's own text fields
    // do, and the keyboard stays.

    private class Press(val x: Float, val y: Float, val rawX: Float, val rawY: Float)

    /** The long press whose menu the page hasn't answered yet. */
    private var longPress: Press? = null
    private var fingerDown = false
    private var selectionDragging = false
    private var selectionToolbar: ActionMode? = null
    private var selectionRequest = 0L
    /** Set when the selection is in a text field. */
    private var selectionEditable = false
    /** Where the selection was started and ended, which the toolbar keeps clear of. */
    private var selectionStartX = 0f
    private var selectionStartY = 0f
    private var selectionEndX = 0f
    private var selectionEndY = 0f

    /** Starts selecting at the long press, if the finger was just pressed long on the page or on a text field. */
    fun startTextSelection(editable: Boolean): Boolean {
        val press = longPress ?: return false
        longPress = null
        selectionEditable = editable
        selectionStartX = press.x
        selectionStartY = press.y
        impl.mouseEvent(WebViewImplementation.MOUSE_SELECT_DOWN, press.x, press.y, press.rawX, press.rawY, WebViewImplementation.BUTTON_PRIMARY)
        if (fingerDown) {
            selectionDragging = true
        } else {
            impl.mouseEvent(WebViewImplementation.MOUSE_SELECT_UP, press.x, press.y, press.rawX, press.rawY, WebViewImplementation.BUTTON_PRIMARY)
            requestSelectedText(press.x, press.y)
        }
        return true
    }

    private fun dragSelection(event: MotionEvent) {
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE ->
                impl.mouseEvent(WebViewImplementation.MOUSE_SELECT_MOVE, event.x, event.y, event.rawX, event.rawY, WebViewImplementation.BUTTON_PRIMARY)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                impl.mouseEvent(WebViewImplementation.MOUSE_SELECT_UP, event.x, event.y, event.rawX, event.rawY, WebViewImplementation.BUTTON_PRIMARY)
                selectionDragging = false
                // The gesture detector saw the long press; it starts afresh with the next touch.
                val cancel = MotionEvent.obtain(event).apply { action = MotionEvent.ACTION_CANCEL }
                gestureDetector.onTouchEvent(cancel)
                cancel.recycle()
                requestSelectedText(event.x, event.y)
            }
        }
    }

    private fun requestSelectedText(x: Float, y: Float) {
        selectionEndX = x
        selectionEndY = y
        if (selectionEditable)
            resetInputMethod()
        impl.requestSelectedText(++selectionRequest)
    }

    fun onSelectedText(requestId: Long, text: String?) {
        if (requestId != selectionRequest || fingerDown)
            return
        // A text field offers to paste into it even with nothing selected.
        val editable = selectionEditable
        if (text.isNullOrBlank() && !editable)
            return
        selectionToolbar?.finish()
        selectionToolbar = startActionMode(object : ActionMode.Callback2() {
            override fun onCreateActionMode(mode: ActionMode, menu: Menu): Boolean {
                if (editable) {
                    if (!text.isNullOrEmpty()) {
                        menu.add(Menu.NONE, android.R.id.cut, 0, android.R.string.cut)
                        menu.add(Menu.NONE, android.R.id.copy, 1, android.R.string.copy)
                    }
                    menu.add(Menu.NONE, android.R.id.paste, 2, android.R.string.paste)
                    menu.add(Menu.NONE, android.R.id.selectAll, 3, android.R.string.selectAll)
                    if (autofill.canRequest)
                        menu.add(Menu.NONE, android.R.id.autofill, 4, android.R.string.autofill)
                    return true
                }
                menu.add(Menu.NONE, android.R.id.copy, 0, android.R.string.copy)
                menu.add(Menu.NONE, SELECTION_SHARE, 1, R.string.share_selection)
                menu.add(Menu.NONE, SELECTION_SEARCH, 2, R.string.web_search)
                menu.add(Menu.NONE, android.R.id.selectAll, 3, android.R.string.selectAll)
                return true
            }

            override fun onPrepareActionMode(mode: ActionMode, menu: Menu) = false

            override fun onActionItemClicked(mode: ActionMode, item: MenuItem): Boolean {
                when (item.itemId) {
                    android.R.id.copy -> context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Text", text))
                    android.R.id.cut -> {
                        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Text", text))
                        // Backspace deletes the selection, as a cut does, and the page sees the edit as typing.
                        sendKey(KEY_BACKSPACE, 0)
                        resetInputMethod()
                    }
                    android.R.id.paste -> {
                        impl.paste()
                        resetInputMethod()
                    }
                    android.R.id.autofill -> post { autofill.request() }
                    SELECTION_SHARE -> {
                        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text)
                        context.startActivity(Intent.createChooser(send, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                    }
                    SELECTION_SEARCH -> text?.let { client?.onSearchText(it) }
                    android.R.id.selectAll -> {
                        mode.finish()
                        impl.selectAll()
                        // The whole page is selected, so the toolbar stays at the top of the viewport. In a text
                        // field, it stays where it was.
                        val top = shownAboveViewport.toFloat()
                        if (!editable) {
                            selectionStartX = width / 2f
                            selectionStartY = top
                        }
                        requestSelectedText(if (editable) selectionEndX else width / 2f, if (editable) selectionEndY else top)
                        return true
                    }
                    else -> return false
                }
                mode.finish()
                return true
            }

            override fun onDestroyActionMode(mode: ActionMode) {
                if (selectionToolbar === mode)
                    selectionToolbar = null
            }

            override fun onGetContentRect(mode: ActionMode, view: View, outRect: Rect) {
                // A finger rests on a line of text, about 24dp high, near its middle.
                val line = 24 * density
                outRect.set(
                    minOf(selectionStartX, selectionEndX).toInt() - 1,
                    (minOf(selectionStartY, selectionEndY) - line / 2).toInt(),
                    maxOf(selectionStartX, selectionEndX).toInt() + 1,
                    (maxOf(selectionStartY, selectionEndY) + line / 2).toInt())
            }
        }, ActionMode.TYPE_FLOATING)
    }

    // --- Pinch to zoom ---
    //
    // The page zooms its visual viewport, as in Chrome: the layout stays as it is and the page is magnified around the
    // fingers. Moving both fingers pans, which scrolls the page.

    private var isPinching = false
    private var lastFocusX = 0f
    private var lastFocusY = 0f
    /** Set when a second finger lands: the rest of this touch sequence belongs to the pinch, not to taps or scrolls. */
    private var touchIsMultiFinger = false

    private val scaleDetector = ScaleGestureDetector(context, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
                isPinching = true
            lastFocusX = detector.focusX
            lastFocusY = detector.focusY
            return true
        }

        override fun onScale(detector: ScaleGestureDetector): Boolean {
            impl.pinch(detector.focusX, detector.focusY, detector.scaleFactor - 1f, true)
            sendScroll(lastFocusX - detector.focusX, lastFocusY - detector.focusY, detector.focusX, detector.focusY)
            lastFocusX = detector.focusX
            lastFocusY = detector.focusY
            return true
        }

        override fun onScaleEnd(detector: ScaleGestureDetector) {
            isPinching = false
            impl.pinch(detector.focusX, detector.focusY, 0f, false)
        }
    })

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (!impl.isInitialized)
            return false
        lastUserInputAt = SystemClock.uptimeMillis()
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                horizontalDrag?.cancel()
                fingerDown = true
                longPress = null
                selectionToolbar?.finish()
                // A pull that still waits to hear where it went is let go of by the next touch.
                endPull(false)
                preferFastRefresh(true)
                // NB: The detector decides whether it waits for a long press as the finger touches the page.
                noteFlingStoppedBy(event)
                gestureDetector.setIsLongpressEnabled(!touchStoppedFling)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                fingerDown = false
                keepFastRefreshFor(FAST_REFRESH_AFTER_TOUCH_MS)
            }
        }
        if (selectionDragging) {
            dragSelection(event)
            return true
        }
        scaleDetector.onTouchEvent(event)
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> touchIsMultiFinger = false
            MotionEvent.ACTION_POINTER_DOWN -> if (!touchIsMultiFinger) {
                touchIsMultiFinger = true
                horizontalDrag?.cancel()
                endScrollGesture(event)
                touchScroll.reset()
                endPull(false)
                // Stop the single-finger gesture in progress (pending long press, scroll).
                val cancel = MotionEvent.obtain(event).apply { action = MotionEvent.ACTION_CANCEL }
                gestureDetector.onTouchEvent(cancel)
                cancel.recycle()
            }
        }
        if (touchIsMultiFinger)
            return true
        // Once the detector recognizes a drag, or the finger caught the page, follow even subpixel moves that it filters out.
        // UP may repeat an older position than the last resampled MOVE. It ends the drag without moving the page.
        if (touchScroll.followsFinger && event.actionMasked == MotionEvent.ACTION_MOVE) {
            touchScroll.moveTo(event.x, event.y, event.eventTime)
            sendTouchScrollStep(event)
        }
        val handled = gestureDetector.onTouchEvent(event)
        if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) {
            if (event.actionMasked == MotionEvent.ACTION_UP)
                horizontalDrag?.release(event)
            else
                horizontalDrag?.cancel()
            endScrollGesture(event)
            touchScroll.reset()
            releasePull(event.actionMasked == MotionEvent.ACTION_UP)
        }
        return handled || super.onTouchEvent(event)
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        // Mouse wheel and trackpad scrolling (e.g. a mouse attached to the device, or the emulator).
        if (impl.isInitialized && event.action == MotionEvent.ACTION_SCROLL) {
            val step = 48 * density
            sendScroll(-event.getAxisValue(MotionEvent.AXIS_HSCROLL) * step, -event.getAxisValue(MotionEvent.AXIS_VSCROLL) * step, event.x, event.y)
            return true
        }
        return super.onGenericMotionEvent(event)
    }

    // --- Keyboard input ---

    override fun onCheckIsTextEditor() = isFocusedEditable

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        if (!isFocusedEditable)
            return null
        outAttrs.inputType = androidInputType(focusedInputType)
        outAttrs.imeOptions = EditorInfo.IME_ACTION_GO or EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN
        if (isIncognito)
            outAttrs.imeOptions = outAttrs.imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        return PageInputConnection()
    }

    /**
     * The page owns the text, so the keyboard's edits are replayed as key presses. While the keyboard is
     * composing a word, each update is applied as "backspace what changed, type the new ending".
     */
    private inner class PageInputConnection : BaseInputConnection(this@WebView, false) {
        private var composing = ""

        private fun typeText(text: String) {
            var index = 0
            while (index < text.length) {
                val codePoint = text.codePointAt(index)
                index += Character.charCount(codePoint)
                if (codePoint == '\n'.code) {
                    sendKey(KEY_RETURN, '\n'.code)
                } else {
                    sendKey(keyCodeForCodePoint(codePoint), codePoint)
                }
            }
        }

        private fun backspace(count: Int) = repeat(count) { sendKey(KEY_BACKSPACE, 0) }

        private fun replaceComposing(newText: String) {
            val common = composing.commonPrefixWith(newText).length
            backspace(composing.codePointCount(common, composing.length))
            typeText(newText.substring(common))
            composing = newText
        }

        override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
            replaceComposing(text.toString())
            return true
        }

        override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
            replaceComposing(text.toString())
            composing = ""
            return true
        }

        override fun finishComposingText(): Boolean {
            composing = ""
            return true
        }

        override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
            backspace(beforeLength)
            repeat(afterLength) { sendKey(KEY_DELETE, 0) }
            return true
        }

        override fun performEditorAction(actionCode: Int): Boolean {
            composing = ""
            sendKey(KEY_RETURN, '\n'.code)
            return true
        }

        override fun performContextMenuAction(id: Int): Boolean {
            when (id) {
                android.R.id.paste, android.R.id.pasteAsPlainText -> {
                    composing = ""
                    impl.paste()
                }
                android.R.id.selectAll -> impl.selectAll()
                else -> return false
            }
            return true
        }

        override fun sendKeyEvent(event: KeyEvent): Boolean {
            dispatchPageKey(event)
            return true
        }
    }

    // --- Autofill: the page's fields are virtual children of this view. ---

    override fun onProvideAutofillVirtualStructure(structure: ViewStructure, flags: Int) = autofill.provideStructure(structure)

    override fun autofill(values: SparseArray<AutofillValue>) = autofill.fill(values)

    override fun isVisibleToUserForAutofill(virtualId: Int) = autofill.isFieldVisible(virtualId)

    override fun onDetachedFromWindow() {
        // The tab is no longer on screen, and the user with it.
        horizontalDrag?.cancel()
        autofill.cancel()
        super.onDetachedFromWindow()
    }

    private fun sendKey(key: Int, codePoint: Int, modifiers: Int = 0) {
        impl.keyEvent(true, key, modifiers, codePoint)
        impl.keyEvent(false, key, modifiers, codePoint)
    }

    /** Hardware keyboards (and the emulator's host keyboard) send KeyEvents directly. */
    private fun dispatchPageKey(event: KeyEvent): Boolean {
        if (!impl.isInitialized)
            return false
        val down = when (event.action) {
            KeyEvent.ACTION_DOWN -> true
            KeyEvent.ACTION_UP -> false
            else -> return false
        }
        var modifiers = 0
        if (event.isAltPressed) modifiers = modifiers or MOD_ALT
        if (event.isCtrlPressed) modifiers = modifiers or MOD_CTRL
        if (event.isShiftPressed) modifiers = modifiers or MOD_SHIFT
        if (event.isMetaPressed) modifiers = modifiers or MOD_SUPER

        val special = specialKeys[event.keyCode]
        val unicode = event.unicodeChar
        val codePoint = when {
            event.keyCode == KeyEvent.KEYCODE_ENTER || event.keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER -> '\n'.code
            special != null -> 0
            else -> unicode
        }
        val key = special ?: keyCodeForCodePoint(unicode)
        if (key == 0 && codePoint == 0)
            return false
        impl.keyEvent(down, key, modifiers, codePoint)
        return true
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        lastUserInputAt = SystemClock.uptimeMillis()
        if (keyCode == KeyEvent.KEYCODE_BACK)
            return super.onKeyDown(keyCode, event)
        return dispatchPageKey(event) || super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK)
            return super.onKeyUp(keyCode, event)
        return dispatchPageKey(event) || super.onKeyUp(keyCode, event)
    }

    override fun onFocusChanged(gainFocus: Boolean, direction: Int, previouslyFocusedRect: android.graphics.Rect?) {
        super.onFocusChanged(gainFocus, direction, previouslyFocusedRect)
        if (impl.isInitialized)
            impl.setHasFocus(gainFocus)
    }

    // --- Drawing ---

    private fun pushGeometry() {
        if (!impl.isInitialized || surfaceHeight <= 0)
            return
        impl.setDevicePixelRatio(pageDensity())
        val screen = screenSize()
        impl.setScreenSize(screen.width(), screen.height())
        pushViewport()
    }

    private fun pushViewport() {
        if (impl.isInitialized && surfaceHeight > 0)
            impl.setViewportGeometry(pageWidth, surfaceHeight, pageHeight, shownAboveViewport)
    }

    /** The size of the display, which pages read as screen.width and its kin, as it is turned now. */
    private fun screenSize(): Rect =
        context.getSystemService(WindowManager::class.java)?.maximumWindowMetrics?.bounds
            ?: resources.displayMetrics.let { Rect(0, 0, it.widthPixels, it.heightPixels) }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        presize(w, h)
    }

    companion object {
        private const val HORIZONTAL_DRAG_TIMEOUT_MS = 300L
        private const val SELECTION_SHARE = 1
        private const val SELECTION_SEARCH = 2
        /** How long after the user touched the page or pressed a key a field that gets the focus counts as theirs. */
        private const val USER_FOCUS_WINDOW_MS = 5000L
        /**
         * How long the display stays fast after the last touch, which is longer than a page takes to spring back past an
         * edge. After a flick, it stays fast for this long after the fling has run out.
         */
        private const val FAST_REFRESH_AFTER_TOUCH_MS = 1500L
        private const val INCHES_PER_METER = 39.37f
        /**
         * How long before the time of a frame the finger was where Android has it in that frame (RESAMPLE_LATENCY of its
         * InputConsumer), which gives the view the moves of the finger before each frame as one move to where it was then.
         */
        private const val INPUT_RESAMPLE_LATENCY_NS = 5_000_000L

        // The Compositor's flings under a finger, as LibCompositing's scroll_fling.rs has them. A fling keeps this share of its
        // speed each millisecond, and stops once it is slower than the slowest one. A flick that comes soon after the finger
        // stopped a fast fling that went the same way gets more of its speed, the more the faster it went.
        private const val FLING_SPEED_SHARE_KEPT_PER_MS = 0.998
        private const val SLOWEST_FLING_SPEED = 8.0
        private const val FASTEST_FLING_SPEED = 20000.0
        private const val SLOWEST_BOOSTED_FLING_SPEED = 350.0
        private const val SLOWEST_BOOSTING_FLICK_SPEED = 150.0
        private const val LONGEST_BOOST_DELAY_MS = 500L
        private const val CARRIED_SPEED_FACTOR = 0.000816
        private const val CARRIED_SPEED_EXPONENT = 1.967
        /** How fast a fling has to scroll a page, in CSS pixels per second, for a tap to only stop it. */
        private const val TAP_STOPS_FLING_SPEED = 20.0
        /** How long a fling that still scrolls a page can go without showing a new frame. */
        private const val LONGEST_FRAME_GAP_OF_A_FLING_MS = 100L
        /** How far the first step of a touch scroll moves the page at most, as the page eases into following the finger. */
        private const val FIRST_SCROLL_STEP_DP = 1f
        /** How far a finger that stopped a fling goes before the page follows it, as no finger lands quite still. */
        private const val CAUGHT_PAGE_SLOP_DP = 2f
        /** How hard a page resists a finger that pulls it past an edge, as the Compositor and UIKit have it. */
        private const val RUBBER_BAND_COEFFICIENT = 0.55f
        /** How far a page is stretched down past its top to refresh it, which leaves room above it for the indicator. */
        const val PULL_TO_REFRESH_DISTANCE_DP = 64f
        /**
         * How long a pull waits after the finger lifted to hear whether it pulled the page itself, which the Compositor tells
         * once the page lets the gesture through, and the end of the gesture otherwise. A pull that hears nothing refreshes
         * nothing.
         */
        private const val LONGEST_WAIT_FOR_SCROLL_GESTURE_ROUTE_MS = 300L
        /** How many CSS pixels wide [desktopLayout] lays pages out, as Chrome does for pages that are for computers. */
        private const val DESKTOP_LAYOUT_WIDTH = 980f

        // Web::UIEvents::KeyCode values (Windows virtual key codes).
        const val KEY_BACKSPACE = 0x08
        const val KEY_TAB = 0x09
        const val KEY_RETURN = 0x0D
        const val KEY_ESCAPE = 0x1B
        const val KEY_DELETE = 0x2E

        // Web::UIEvents::KeyModifier values.
        const val MOD_ALT = 1
        const val MOD_CTRL = 2
        const val MOD_SHIFT = 4
        const val MOD_SUPER = 8

        private val specialKeys = mapOf(
            KeyEvent.KEYCODE_DEL to KEY_BACKSPACE,
            KeyEvent.KEYCODE_FORWARD_DEL to KEY_DELETE,
            KeyEvent.KEYCODE_TAB to KEY_TAB,
            KeyEvent.KEYCODE_ENTER to KEY_RETURN,
            KeyEvent.KEYCODE_NUMPAD_ENTER to KEY_RETURN,
            KeyEvent.KEYCODE_ESCAPE to KEY_ESCAPE,
            KeyEvent.KEYCODE_PAGE_UP to 0x21,
            KeyEvent.KEYCODE_PAGE_DOWN to 0x22,
            KeyEvent.KEYCODE_MOVE_END to 0x23,
            KeyEvent.KEYCODE_MOVE_HOME to 0x24,
            KeyEvent.KEYCODE_DPAD_LEFT to 0x25,
            KeyEvent.KEYCODE_DPAD_UP to 0x26,
            KeyEvent.KEYCODE_DPAD_RIGHT to 0x27,
            KeyEvent.KEYCODE_DPAD_DOWN to 0x28,
        )

        /** What tells the keyboard what it types into, such as not to suggest or learn passwords. */
        fun androidInputType(htmlType: String): Int = when (htmlType) {
            "password" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD
            "email" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS
            "url" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            "tel" -> InputType.TYPE_CLASS_PHONE
            "number" -> InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_FLAG_DECIMAL or InputType.TYPE_NUMBER_FLAG_SIGNED
            else -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_WEB_EDIT_TEXT
        }

        fun keyCodeForCodePoint(codePoint: Int): Int = when (codePoint) {
            in 'a'.code..'z'.code -> codePoint - 'a'.code + 'A'.code
            in 'A'.code..'Z'.code, in '0'.code..'9'.code -> codePoint
            ' '.code -> 0x20
            else -> 0
        }
    }
}
