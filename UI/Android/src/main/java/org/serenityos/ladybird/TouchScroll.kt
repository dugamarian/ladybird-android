/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import kotlin.math.abs
import kotlin.math.hypot

/** Single-finger motion in device pixels, from the first detected drag through the lift. */
internal class TouchScroll {
    private enum class Axis { FREE, HORIZONTAL, VERTICAL }
    private var axis = Axis.FREE
    private var lastX = 0f
    private var lastY = 0f
    private var lastMovementAt = 0L
    private var remainderX = 0f
    private var remainderY = 0f

    var active = false
        private set
    var startedHorizontally = false
        private set
    var dx = 0f
        private set
    var dy = 0f
        private set

    fun reset() {
        active = false
        startedHorizontally = false
        axis = Axis.FREE
        dx = 0f
        dy = 0f
        remainderX = 0f
        remainderY = 0f
    }

    fun alongX(value: Float) = if (axis == Axis.VERTICAL) 0f else value
    fun alongY(value: Float) = if (axis == Axis.HORIZONTAL) 0f else value

    fun start(x: Float, y: Float, distanceX: Float, distanceY: Float, slop: Int, time: Long, maxFirstStep: Float) {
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
        if (x == lastX && y == lastY) {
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
        if (dx != 0f || dy != 0f)
            lastMovementAt = time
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
