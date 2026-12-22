/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.drawable.GradientDrawable
import android.util.AttributeSet
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import android.view.animation.DecelerateInterpolator
import android.widget.LinearLayout
import androidx.core.animation.addListener
import androidx.core.view.doOnPreDraw
import androidx.core.view.updatePadding
import kotlin.math.abs

/**
 * A panel at the bottom of its parent, whose first child is its header and whose second one scrolls. The user drags it by
 * the header, or by its content once that's at its top, between three sizes, and closes it by dragging it out of view.
 * Unlike in a dialog, what's behind it stays in use.
 */
internal class SummarySheet(context: Context, attributes: AttributeSet?) : LinearLayout(context, attributes) {
    enum class Size {
        /** Only the header, to read what's behind the sheet. */
        Header,
        Half,
        Full
    }

    /** Changes at once, while [resize] moves the sheet there. */
    var size = Size.Half
        set(value) {
            field = value
            requestLayout()
        }

    /** The part of the parent that the sheet keeps clear of at its largest, such as the status bar. */
    var topInset = 0
        set(value) {
            if (field == value) return
            field = value
            requestLayout()
        }

    /** What the keyboard covers of the sheet, which rises by as much, up to its largest size, with its content above that. */
    var bottomInset = 0
        set(value) {
            if (field == value) return
            field = value
            insetAnimator?.cancel()
            insetAnimator = ValueAnimator.ofInt(paddingBottom, value).apply {
                duration = MILLIS
                interpolator = DecelerateInterpolator(1.8f)
                addUpdateListener { updatePadding(bottom = it.animatedValue as Int) }
                start()
            }
        }

    /** The user has begun to drag the sheet. */
    var onDragged: () -> Unit = {}

    /** The user has dragged the sheet out of view. */
    var onDraggedAway: () -> Unit = {}

    private val header get() = getChildAt(0)
    private val content get() = getChildAt(1)
    private val configuration = ViewConfiguration.get(context)
    private var available = 0
    // The height on the way from one size to another. Below the header's, the sheet moves out of view instead.
    private var passing: Float? = null
    private var animator: ValueAnimator? = null
    private var insetAnimator: ValueAnimator? = null

    private var velocity: VelocityTracker? = null
    private var dragging = false
    private var pressedHeader = false
    private var pressedContent = false
    private var pressedX = 0f
    private var pressedY = 0f
    private var lastY = 0f

    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()

    private fun heightOf(size: Size): Int {
        val least = header.layoutParams.height
        val most = (available - topInset - dp(8)).coerceAtLeast(least)
        return when (size) {
            Size.Header -> least
            // Half of a phone on its side has room for a line or two.
            Size.Half -> (maxOf(available / 2, dp(300)) + paddingBottom).coerceAtMost(most)
            Size.Full -> most
        }
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        available = MeasureSpec.getSize(heightMeasureSpec)
        val width = MeasureSpec.getSize(widthMeasureSpec).coerceAtMost(dp(MAX_WIDTH_DP))
        val height = passing?.toInt() ?: heightOf(size)
        super.onMeasure(
            MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(height.coerceAtLeast(header.layoutParams.height), MeasureSpec.EXACTLY)
        )
    }

    override fun onSizeChanged(width: Int, height: Int, oldWidth: Int, oldHeight: Int) {
        super.onSizeChanged(width, height, oldWidth, oldHeight)
        // As small as a toolbar, it has the corners of one, as nothing should show behind them.
        val radius = dp(16) * ((height - header.layoutParams.height) / dp(40).toFloat()).coerceIn(0f, 1f)
        (background.mutate() as? GradientDrawable)?.cornerRadii = floatArrayOf(radius, radius, radius, radius, 0f, 0f, 0f, 0f)
    }

    private fun moveTo(height: Float) {
        passing = height
        translationY = (header.layoutParams.height - height).coerceAtLeast(0f)
        requestLayout()
    }

    private fun animateTo(target: Int, then: () -> Unit) {
        animator?.cancel()
        animator = ValueAnimator.ofFloat(passing ?: height.toFloat(), target.toFloat()).apply {
            duration = MILLIS
            interpolator = DecelerateInterpolator(1.8f)
            addUpdateListener { moveTo(it.animatedValue as Float) }
            var canceled = false
            addListener(onCancel = { canceled = true }, onEnd = { if (!canceled) then() })
            start()
        }
    }

    /** Comes into view from below. */
    fun slideIn() {
        moveTo(0f)
        // It doesn't know the size of its parent before.
        doOnPreDraw { resize(size) }
    }

    fun resize(newSize: Size) {
        size = newSize
        animateTo(heightOf(newSize)) {
            passing = null
            requestLayout()
        }
    }

    /** Goes out of view, and then does [then]. */
    fun slideOut(then: () -> Unit) = animateTo(0, then)

    private fun settle(velocityY: Float) {
        val from = passing ?: return
        val sizes = Size.entries
        val target = when {
            velocityY < -FLING_DP * resources.displayMetrics.density -> sizes.firstOrNull { heightOf(it) > from } ?: Size.Full
            velocityY > FLING_DP * resources.displayMetrics.density -> sizes.lastOrNull { heightOf(it) < from }
            from < heightOf(Size.Header) / 2 -> null
            else -> sizes.minBy { abs(heightOf(it) - from) }
        }
        if (target != null) resize(target) else slideOut(onDraggedAway)
    }

    override fun onInterceptTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> press(event)
            MotionEvent.ACTION_MOVE -> {
                track(event)
                val dy = event.rawY - pressedY
                if (abs(dy) > configuration.scaledTouchSlop && abs(dy) > abs(event.rawX - pressedX) &&
                    (pressedHeader || (pressedContent && dy > 0 && !content.canScrollVertically(-1))))
                    startDrag(event)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> endDrag(settles = false)
        }
        return dragging
    }

    // A tap on the header is a click on it.
    @Suppress("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> press(event)
            MotionEvent.ACTION_MOVE -> {
                track(event)
                if (!dragging && abs(event.rawY - pressedY) > configuration.scaledTouchSlop) startDrag(event)
                if (dragging) {
                    moveTo(((passing ?: height.toFloat()) + lastY - event.rawY).coerceIn(0f, heightOf(Size.Full).toFloat()))
                    lastY = event.rawY
                }
            }
            // The finger that's left may be somewhere else.
            MotionEvent.ACTION_POINTER_UP -> lastY = event.getRawY(if (event.actionIndex == 0) 1 else 0)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> endDrag(settles = true)
        }
        // What's behind the sheet gets none of its touches.
        return true
    }

    private fun press(event: MotionEvent) {
        pressedX = event.rawX
        pressedY = event.rawY
        pressedHeader = event.y < header.bottom
        pressedContent = !pressedHeader && event.y < content.bottom
        velocity?.recycle()
        velocity = VelocityTracker.obtain()
        track(event)
    }

    private fun track(event: MotionEvent) {
        // The sheet moves with the finger, so only the screen's coordinates tell how fast that is.
        val copy = MotionEvent.obtain(event)
        copy.offsetLocation(event.rawX - event.x, event.rawY - event.y)
        velocity?.addMovement(copy)
        copy.recycle()
    }

    private fun startDrag(event: MotionEvent) {
        dragging = true
        onDragged()
        animator?.cancel()
        passing = passing ?: height.toFloat()
        lastY = event.rawY
        parent?.requestDisallowInterceptTouchEvent(true)
    }

    private fun endDrag(settles: Boolean) {
        val tracker = velocity
        velocity = null
        if (dragging && settles) {
            tracker?.computeCurrentVelocity(1000, configuration.scaledMaximumFlingVelocity.toFloat())
            settle(tracker?.yVelocity ?: 0f)
        }
        dragging = false
        tracker?.recycle()
    }

    override fun onDetachedFromWindow() {
        animator?.cancel()
        insetAnimator?.cancel()
        super.onDetachedFromWindow()
    }

    companion object {
        /** On a wider screen, the sheet leaves what's beside it in view. */
        const val MAX_WIDTH_DP = 640

        // In dp per second.
        private const val FLING_DP = 600

        // From one size to another, or up with the keyboard.
        private const val MILLIS = 220L
    }
}
