/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TouchScrollTest {
    private val scroll = TouchScroll()

    private fun expectStep(x: Float, y: Float) {
        assertEquals(x, scroll.dx, 0.0001f)
        assertEquals(y, scroll.dy, 0.0001f)
    }

    @Test
    fun limitsOnlyTheFirstStepOfAFastDrag() {
        scroll.start(20f, 90f, 0f, 30f, 8, 100L, maxFirstStep = 2f)
        expectStep(0f, 2f)
        scroll.moveTo(20f, 80f, 108L)
        expectStep(0f, 10f)
    }

    @Test
    fun keepsFractionalMovesWhileTheFingerIsDown() {
        scroll.start(20f, 90f, 0f, 10f, 8, 100L, maxFirstStep = 5f)
        expectStep(0f, 2f)
        scroll.moveTo(19f, 89.75f, 108L)
        expectStep(0f, 0.25f)
        scroll.moveTo(18f, 89.75f, 116L)
        expectStep(0f, 0f)
        assertEquals(0f, scroll.alongX(500f), 0f)
    }

    @Test
    fun restoresTheDiagonalOnlyOnAnActualMove() {
        scroll.start(24f, 32f, 6f, 8f, 5, 100L, maxFirstStep = 5f)
        expectStep(0f, 4f)
        scroll.moveTo(24f, 32f, 108L)
        expectStep(0f, 0f)
        scroll.moveTo(23f, 32.5f, 116L)
        expectStep(4f, -0.5f)
        scroll.moveTo(23f, 32.5f, 124L)
        expectStep(0f, 0f)
    }

    @Test
    fun zeroFirstStepDoesNotLockAHorizontalDragToTheVerticalAxis() {
        scroll.start(100f, 100f, 8f, 0f, 8, 100L, maxFirstStep = 5f)
        expectStep(0f, 0f)
        scroll.moveTo(95f, 99f, 108L)
        expectStep(5f, 0f)
        assertEquals(0f, scroll.alongY(500f), 0f)
    }

    @Test
    fun discardsTheRemainderOnCancellationAndAllowsReversal() {
        scroll.start(80f, 80f, 20f, 20f, 8, 100L, maxFirstStep = 5f)
        scroll.reset()
        assertFalse(scroll.active)
        assertFalse(scroll.canFling(105L, 500f, 500f, 50))
        scroll.start(80f, 70f, 0f, 10f, 8, 110L, maxFirstStep = 5f)
        scroll.moveTo(80f, 73f, 118L)
        expectStep(0f, -3f)
    }

    @Test
    fun liftingAfterAPauseDoesNotResumeTheDrag() {
        scroll.start(20f, 90f, 0f, 10f, 8, 100L, maxFirstStep = 5f)
        scroll.moveTo(20f, 85f, 120L)
        scroll.moveTo(20f, 85f, 160L)
        scroll.moveTo(21f, 85f, 192L)
        assertFalse(scroll.canFling(200L, 0f, -300f, 50))
        scroll.moveTo(21f, 75f, 220L)
        assertTrue(scroll.canFling(230L, 0f, -300f, 50))
    }

    @Test
    fun motionAcrossTheLockedAxisCannotStartMomentum() {
        scroll.start(20f, 90f, 0f, 10f, 8, 100L, maxFirstStep = 5f)
        assertFalse(scroll.canFling(110L, 300f, -50f, 50))
        scroll.start(20f, 90f, 10f, 0f, 8, 200L, maxFirstStep = 5f)
        assertFalse(scroll.canFling(210L, -30f, 300f, 50))
    }

    @Test
    fun quickFlicksStillGlideEvenWhenTheDragWasShort() {
        scroll.start(20f, 90f, 0f, 10f, 8, 100L, maxFirstStep = 5f)
        assertTrue(scroll.canFling(108L, 0f, -2000f, 50))
        assertTrue(scroll.canFling(179L, 0f, -2000f, 50))
        scroll.start(20f, 90f, 10f, 10f, 8, 200L, maxFirstStep = 5f)
        assertTrue(scroll.canFling(216L, -1200f, -1500f, 50))
    }
}
