/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.withSign

/**
 * Single-finger motion in device pixels, from the first detected drag through the lift, or from the touch on for a page
 * that the finger caught as it still scrolled on from a flick.
 */
internal class TouchScroll {
    private enum class Axis { FREE, HORIZONTAL, VERTICAL }
    private var axis = Axis.FREE
    private var lastX = 0f
    private var lastY = 0f
    private var lastMovementAt = 0L
    private var remainderX = 0f
    private var remainderY = 0f
    private var caught = false
    private var caughtX = 0f
    private var caughtY = 0f
    private var caughtSlop = 0f

    /** Set once the finger went far enough for a drag. */
    var active = false
        private set
    /** Whether the page goes along with the finger. */
    val followsFinger get() = active || caught
    /** Set if the page went up or down with the finger that caught it, before that went far enough for a drag. */
    var movedCaughtPage = false
        private set
    var startedHorizontally = false
        private set
    var dx = 0f
        private set
    var dy = 0f
        private set

    fun reset() {
        active = false
        caught = false
        movedCaughtPage = false
        startedHorizontally = false
        axis = Axis.FREE
        dx = 0f
        dy = 0f
        remainderX = 0f
        remainderY = 0f
    }

    /**
     * The finger touches a page that still scrolls up or down from a flick. The page goes up and down with it almost at
     * once, as Android's own lists do: it would otherwise stand still until the finger went far enough for a drag, in the
     * middle of one flick after another. A finger wavers by less than the slop as it lands.
     */
    fun catchPage(x: Float, y: Float, slop: Float) {
        reset()
        caught = true
        axis = Axis.VERTICAL
        caughtX = x
        caughtY = y
        caughtSlop = slop
        lastX = x
        lastY = y
    }

    fun alongX(value: Float) = if (axis == Axis.VERTICAL) 0f else value
    fun alongY(value: Float) = if (axis == Axis.HORIZONTAL) 0f else value

    fun start(x: Float, y: Float, distanceX: Float, distanceY: Float, slop: Int, time: Long, maxFirstStep: Float) {
        val pageIsWithFinger = caught
        reset()
        active = true
        lastX = x
        lastY = y
        lastMovementAt = time
        // Choose the axis before subtracting touch slop, even if the first step rounds down to zero.
        startedHorizontally = abs(distanceX) > abs(distanceY)
        axis = when {
            abs(distanceX) <= abs(distanceY) * AXIS_LOCK_SLOPE -> Axis.VERTICAL
            abs(distanceY) <= abs(distanceX) * AXIS_LOCK_SLOPE -> Axis.HORIZONTAL
            else -> Axis.FREE
        }
        // The page is with the finger that caught it already. Going sideways, that starts a drag like any other.
        if (pageIsWithFinger && !startedHorizontally)
            return
        val distance = hypot(distanceX, distanceY)
        val share = if (distance > slop) (distance - slop).coerceAtMost(maxFirstStep) / distance else 0f
        dx = alongX(distanceX * share)
        dy = alongY(distanceY * share)
        // Route by the dominant axis so a carousel cannot capture a vertical drag.
        if (axis == Axis.FREE) {
            if (!startedHorizontally) {
                remainderX = dx
                dx = 0f
            } else {
                remainderY = dy
                dy = 0f
            }
        }
    }

    fun moveTo(x: Float, y: Float, time: Long) {
        if ((x == lastX && y == lastY) || (!active && !movesCaughtPageTo(x, y))) {
            dx = 0f
            dy = 0f
            return
        }
        dx = alongX(lastX - x + remainderX)
        dy = alongY(lastY - y + remainderY)
        lastX = x
        lastY = y
        remainderX = 0f
        remainderY = 0f
        if (dx != 0f || dy != 0f) {
            lastMovementAt = time
            movedCaughtPage = movedCaughtPage || !active
        }
    }

    /** Whether the finger that caught the page takes it there, rather than wavers or is about to swipe sideways. */
    private fun movesCaughtPageTo(x: Float, y: Float): Boolean {
        val distance = y - caughtY
        if (abs(x - caughtX) > abs(distance))
            return false
        if (!movedCaughtPage) {
            if (abs(distance) <= caughtSlop)
                return false
            lastY = caughtY + caughtSlop.withSign(distance)
        }
        return true
    }

    // GestureDetector can call onFling for speed on the axis we discarded. Check the remaining velocity.
    fun canFling(liftTime: Long, velocityX: Float, velocityY: Float, minimumVelocity: Int): Boolean {
        return active && liftTime - lastMovementAt in 0L until STOPPED_BEFORE_LIFT_MS &&
            (abs(alongX(velocityX)) > minimumVelocity || abs(alongY(velocityY)) > minimumVelocity)
    }

    private companion object {
        const val AXIS_LOCK_SLOPE = 0.57735f // tan(30 degrees)
        // Chromium's VelocityTracker allows for delayed UP delivery, then discards stale movement.
        const val STOPPED_BEFORE_LIFT_MS = 80L
    }
}
