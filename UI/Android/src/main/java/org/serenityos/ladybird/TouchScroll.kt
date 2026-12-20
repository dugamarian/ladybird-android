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
    private var remainderX = 0f
    private var remainderY = 0f

    var active = false
        private set
    var dx = 0f
        private set
    var dy = 0f
        private set

    fun reset() {
        active = false
        axis = Axis.FREE
        remainderX = 0f
        remainderY = 0f
    }

    fun alongX(value: Float) = if (axis == Axis.VERTICAL) 0f else value
    fun alongY(value: Float) = if (axis == Axis.HORIZONTAL) 0f else value

    fun start(x: Float, y: Float, distanceX: Float, distanceY: Float, slop: Int) {
        reset()
        active = true
        lastX = x
        lastY = y
        // Choose the axis before subtracting touch slop, even if the first step rounds down to zero.
        axis = when {
            abs(distanceX) <= abs(distanceY) * AXIS_LOCK_SLOPE -> Axis.VERTICAL
            abs(distanceY) <= abs(distanceX) * AXIS_LOCK_SLOPE -> Axis.HORIZONTAL
            else -> Axis.FREE
        }
        val distance = hypot(distanceX, distanceY)
        val share = if (distance > slop) (distance - slop) / distance else 0f
        dx = alongX(distanceX * share)
        dy = alongY(distanceY * share)
        // Route by the dominant axis so a carousel cannot capture a vertical drag.
        if (axis == Axis.FREE) {
            if (abs(dy) >= abs(dx)) {
                remainderX = dx
                dx = 0f
            } else {
                remainderY = dy
                dy = 0f
            }
        }
    }

    // GestureDetector does not call onScroll for ACTION_UP. Include its position before handing off to momentum.
    fun moveTo(x: Float, y: Float) {
        dx = alongX(lastX - x + remainderX)
        dy = alongY(lastY - y + remainderY)
        lastX = x
        lastY = y
        remainderX = 0f
        remainderY = 0f
    }

    private companion object {
        const val AXIS_LOCK_SLOPE = 0.57735f // tan(30 degrees)
    }
}
