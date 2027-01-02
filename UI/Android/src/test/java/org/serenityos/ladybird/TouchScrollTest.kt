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
        assertTrue(scroll.startedHorizontally)
        expectStep(0f, 0f)
        scroll.moveTo(95f, 99f, 108L)
        expectStep(5f, 0f)
        assertEquals(0f, scroll.alongY(500f), 0f)
    }

    @Test
    fun routesBothDirectionsByTheInitialDragEvenWhenTheFingerTurns() {
        for (sign in listOf(-1f, 1f)) {
            scroll.start(100f, 100f, sign * 8f, 6f, 5, 100L, maxFirstStep = 5f)
            assertTrue(scroll.startedHorizontally)
            expectStep(sign * 4f, 0f)
            scroll.moveTo(100f, 60f, 108L)
            assertTrue(scroll.startedHorizontally)
            scroll.reset()
            assertFalse(scroll.startedHorizontally)
        }
    }

    @Test
    fun aVerticalOrTiedStartNeverAsksTheCarouselEvenAfterSidewaysDrift() {
        for (x in listOf(-8f, -6f, 0f, 6f, 8f)) {
            for (y in listOf(-8f, 8f)) {
                scroll.start(100f, 100f, x, y, 5, 100L, maxFirstStep = 5f)
                assertFalse(scroll.startedHorizontally)
                assertEquals(0f, scroll.dx, 0f)
                scroll.moveTo(60f, 100f, 108L)
                assertFalse(scroll.startedHorizontally)
            }
        }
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
    fun aCaughtPageFollowsTheFingerBeforeItIsADrag() {
        scroll.catchPage(20f, 90f, slop = 2f)
        assertTrue(scroll.followsFinger)
        assertFalse(scroll.active)
        scroll.moveTo(21f, 85f, 108L)
        expectStep(0f, 3f)
        assertTrue(scroll.movedCaughtPage)
        scroll.moveTo(21f, 78f, 116L)
        expectStep(0f, 7f)
        // The detector tells of the drag with the whole way from the touch, which the page went already.
        scroll.start(21f, 78f, -1f, 12f, 8, 116L, maxFirstStep = 2f)
        expectStep(0f, 0f)
        assertTrue(scroll.active)
        scroll.moveTo(23f, 70f, 124L)
        expectStep(0f, 8f)
        assertTrue(scroll.canFling(130L, 0f, -2000f, 50))
    }

    @Test
    fun aCaughtPageStaysUnderAFingerThatOnlyStopsIt() {
        scroll.catchPage(20f, 90f, slop = 2f)
        for ((x, y) in listOf(20f to 90f, 20.5f to 91f, 20f to 88f)) {
            scroll.moveTo(x, y, 108L)
            expectStep(0f, 0f)
        }
        assertFalse(scroll.movedCaughtPage)
        assertFalse(scroll.canFling(109L, 0f, -500f, 50))
    }

    @Test
    fun aCaughtPageFollowsTheFingerBackAndForth() {
        scroll.catchPage(20f, 90f, slop = 2f)
        scroll.moveTo(20f, 95f, 108L)
        expectStep(0f, -3f)
        scroll.moveTo(20f, 91f, 116L)
        expectStep(0f, 4f)
    }

    @Test
    fun aSidewaysSwipeThatCaughtThePageStartsAsAnyOther() {
        scroll.catchPage(100f, 100f, slop = 2f)
        scroll.moveTo(95f, 97f, 108L)
        expectStep(0f, 0f)
        assertFalse(scroll.movedCaughtPage)
        scroll.start(90f, 97f, 10f, 3f, 8, 116L, maxFirstStep = 5f)
        assertTrue(scroll.startedHorizontally)
        assertTrue(scroll.dx > 0f)
        assertEquals(0f, scroll.dy, 0f)
    }

    @Test
    fun theNextTouchLetsGoOfACaughtPage() {
        scroll.catchPage(20f, 90f, slop = 2f)
        scroll.moveTo(20f, 80f, 108L)
        scroll.reset()
        assertFalse(scroll.followsFinger)
        assertFalse(scroll.movedCaughtPage)
        scroll.start(20f, 60f, 0f, 30f, 8, 200L, maxFirstStep = 2f)
        expectStep(0f, 2f)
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
