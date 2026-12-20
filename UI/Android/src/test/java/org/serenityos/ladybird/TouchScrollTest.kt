/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class TouchScrollTest {
    private val scroll = TouchScroll()

    private fun expectStep(x: Float, y: Float) {
        assertEquals(x, scroll.dx, 0.0001f)
        assertEquals(y, scroll.dy, 0.0001f)
    }

    @Test
    fun includesTheLastFractionalMovementBeforeLiftOnce() {
        scroll.start(20f, 90f, 0f, 10f, 8)
        expectStep(0f, 2f)
        scroll.moveTo(19f, 89.75f)
        expectStep(0f, 0.25f)
        scroll.moveTo(18f, 89.75f)
        expectStep(0f, 0f)
        assertEquals(0f, scroll.alongX(500f), 0f)
    }

    @Test
    fun routesByTheDominantAxisAndRestoresTheDiagonalEvenOnImmediateLift() {
        scroll.start(24f, 32f, 6f, 8f, 5)
        expectStep(0f, 4f)
        scroll.moveTo(23f, 32.5f)
        expectStep(4f, -0.5f)
        scroll.moveTo(23f, 32.5f)
        expectStep(0f, 0f)
    }

    @Test
    fun zeroFirstStepDoesNotLockAHorizontalDragToTheVerticalAxis() {
        scroll.start(100f, 100f, 8f, 0f, 8)
        expectStep(0f, 0f)
        scroll.moveTo(95f, 99f)
        expectStep(5f, 0f)
        assertEquals(0f, scroll.alongY(500f), 0f)
    }

    @Test
    fun discardsTheRemainderOnCancellationAndAllowsReversal() {
        scroll.start(80f, 80f, 20f, 20f, 8)
        scroll.reset()
        assertFalse(scroll.active)
        scroll.start(80f, 70f, 0f, 10f, 8)
        scroll.moveTo(80f, 73f)
        expectStep(0f, -3f)
    }
}
