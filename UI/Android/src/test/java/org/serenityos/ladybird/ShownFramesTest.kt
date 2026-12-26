/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Test

class ShownFramesTest {
    private val frames = ShownFrames()
    private var now = 1_000_000_000_000L

    /** Shows [count] frames, each [interval] nanoseconds after the one before. */
    private fun show(count: Int, interval: Long) {
        frames.add(LongArray(count) { now + (it + 1) * interval })
        now += count * interval
    }

    /** What the table says over the last second, the last five, and since the reset. */
    private fun row(name: String): List<String> {
        val line = frames.linesOfTable().single { it.startsWith(name) }
        return line.removePrefix(name).trim().split(Regex(" +"))
    }

    @Test
    fun aFrameWithEachRefreshComesAtTheRateOfTheDisplay() {
        show(1200, AT_120_HZ)
        assertEquals(listOf("120.0", "120.0", "120.0"), row("fps"))
        assertEquals(List(3) { "8.3/8.3/8.3" }, row("interval ms"))
        assertEquals(listOf("0", "0", "0"), row("unseen"))
        assertEquals(120, frames.countInSecondBefore(now))
    }

    @Test
    fun refreshesWithoutAFrameShowInTheLongestIntervals() {
        // Two of a hundred frames come a refresh late.
        repeat(12) {
            show(49, AT_120_HZ)
            show(1, 2 * AT_120_HZ)
        }
        assertEquals("8.3/8.3/16.7", row("interval ms")[2])
        assertEquals("117.6", row("fps")[2])
    }

    @Test
    fun aRestIsNoTimeBetweenFrames() {
        show(60, AT_120_HZ)
        now += 3_000_000_000L
        show(60, AT_120_HZ)
        assertEquals(listOf("120.0", "120.0", "120.0"), row("fps"))
        assertEquals("8.3/8.3/8.3", row("interval ms")[1])
    }

    @Test
    fun aFrameThatAnotherReplacedBeforeTheDisplayShowedItIsUnseen() {
        show(10, AT_120_HZ)
        frames.add(longArrayOf(now, now))
        show(10, AT_120_HZ)
        assertEquals(listOf("2", "2", "2"), row("unseen"))
        assertEquals("120.0", row("fps")[2])
        assertEquals(20, frames.countInSecondBefore(now))
    }

    @Test
    fun eachSpanTellsOfItsOwnFrames() {
        show(600, 2 * AT_120_HZ)
        show(240, AT_120_HZ)
        assertEquals("120.0", row("fps")[0])
        // Two seconds at 120 frames a second and the three before at 60.
        assertEquals("84.0", row("fps")[1])
        assertEquals("70.0", row("fps")[2])
        assertEquals("16.7/16.7/16.7", row("interval ms")[2])
    }

    @Test
    fun aResetLeavesOutWhatCameBefore() {
        show(600, 2 * AT_120_HZ)
        frames.reset()
        assertEquals(emptyList<String>(), frames.linesOfTable())
        assertEquals(0, frames.countInSecondBefore(now))
        show(1, AT_120_HZ)
        assertEquals(listOf("-", "-", "-"), row("fps"))
        show(60, AT_120_HZ)
        assertEquals(listOf("120.0", "120.0", "120.0"), row("fps"))
    }

    @Test
    fun theFrameRateFallsToZeroWhileThePageRests() {
        show(240, AT_120_HZ)
        assertEquals(120, frames.countInSecondBefore(now))
        assertEquals(60, frames.countInSecondBefore(now + 500_000_000L))
        assertEquals(0, frames.countInSecondBefore(now + 1_000_000_000L))
        // The table keeps telling of how the page moved.
        assertEquals("120.0", row("fps")[0])
    }

    @Test
    fun theColumnsLineUpWithTheTableOfTheCompositor() {
        show(20, 90_000_000L)
        show(20, 90_000_000L)
        assertEquals("on screen              1 s           5 s   since reset", frames.linesOfTable().first())
        assertEquals("interval ms  90.0/90.0/90.0 90.0/90.0/90.0 90.0/90.0/90.0", frames.linesOfTable()[2])
        assertEquals(listOf(54), frames.linesOfTable().filterNot { it.startsWith("interval") }.map { it.length }.distinct())
    }

    private companion object {
        // NB: Rounded up, so that no more than 120 of these fit into a second.
        const val AT_120_HZ = 8_333_334L
    }
}
