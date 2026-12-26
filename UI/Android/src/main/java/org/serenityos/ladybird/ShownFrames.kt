/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.util.Locale
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * How the frames of a page came out on the display, for the overlay of the developer tools: over the last second, the
 * last five seconds, and since the counts were zeroed.
 *
 * The spans end with the latest frame rather than now, so what they tell stands still while the page does. A page that
 * shows nothing new for [SHORTEST_REST_NS] rests, and the time until its next frame isn't one between frames. Why frames
 * came late is for the compositor to tell, which knows when they were due.
 */
class ShownFrames {
    private class Frame(
        val shownAt: Long,
        /** How long after the frame before it, unless the page rested in between. */
        val interval: Long?,
    ) {
        /** How many frames came with the same refresh, each in place of the one before, which nobody saw. */
        var unseen = 0
    }

    private class Span {
        private val countByTenthOfAMillisecond = IntArray((SHORTEST_REST_NS / TENTH_OF_A_MILLISECOND_NS).toInt() + 1)
        private var intervals = 0
        private var sumOfIntervals = 0L
        private var frames = 0
        private var unseen = 0

        fun add(frame: Frame) {
            ++frames
            val interval = frame.interval ?: return
            ++countByTenthOfAMillisecond[(interval / TENTH_OF_A_MILLISECOND_NS.toDouble()).roundToInt()]
            ++intervals
            sumOfIntervals += interval
        }

        fun addUnseen(count: Int) {
            unseen += count
        }

        val framesPerSecond: String
            get() = if (intervals == 0) NOTHING_TO_TELL else "%.1f".format(Locale.ROOT, intervals * 1e9 / sumOfIntervals)

        /** The times between frames that half of them, 95 and 99 of a hundred were no longer than, in milliseconds. */
        val percentiles: String
            get() = if (intervals == 0) NOTHING_TO_TELL else listOf(50, 95, 99).joinToString("/") { "%.1f".format(Locale.ROOT, percentile(it)) }

        val unseenFrames: String
            get() = if (frames == 0) NOTHING_TO_TELL else unseen.toString()

        private fun percentile(percent: Int): Double {
            val rank = max(1, (intervals.toLong() * percent + 99) / 100)
            var counted = 0L
            val tenths = countByTenthOfAMillisecond.indexOfFirst { count ->
                counted += count
                counted >= rank
            }
            return tenths / 10.0
        }
    }

    /** The frames of the longest recent span, the earliest first. */
    private val recentFrames = ArrayDeque<Frame>()
    private var sinceReset = Span()

    /** Takes in frames that the display showed at these times, in nanoseconds of [System.nanoTime], the earliest first. */
    fun add(times: LongArray) {
        for (time in times) {
            val latest = recentFrames.lastOrNull()
            val interval = latest?.let { time - it.shownAt }
            if (interval != null && interval < SHORTEST_REFRESH_INTERVAL_NS) {
                ++latest.unseen
                sinceReset.addUnseen(1)
                continue
            }
            val frame = Frame(time, interval?.takeIf { it < SHORTEST_REST_NS })
            recentFrames.addLast(frame)
            sinceReset.add(frame)
            while (time - recentFrames.first().shownAt >= RECENT_SPANS_NS.last() || recentFrames.size > MAXIMUM_RECENT_FRAME_COUNT)
                recentFrames.removeFirst()
        }
    }

    /** Zeroes the counts. The next frame is the first one counted. */
    fun reset() {
        recentFrames.clear()
        sinceReset = Span()
    }

    /** How many frames the display showed in the second before [now], a time of [System.nanoTime]. */
    fun countInSecondBefore(now: Long): Int = recentFrames.count { now - it.shownAt in 0 until RECENT_SPANS_NS.first() }

    /** A table in the form of the compositor's, for a font whose characters are all as wide. Empty without frames. */
    fun linesOfTable(): List<String> {
        val latest = recentFrames.lastOrNull() ?: return emptyList()
        val spans = RECENT_SPANS_NS.map { length ->
            Span().apply {
                for (frame in recentFrames) {
                    if (latest.shownAt - frame.shownAt < length) {
                        add(frame)
                        addUnseen(frame.unseen)
                    }
                }
            }
        } + sinceReset
        return listOf(
            line("on screen", listOf("1 s", "5 s", "since reset")),
            line("fps", spans.map { it.framesPerSecond }),
            line("interval ms", spans.map { it.percentiles }),
            line("unseen", spans.map { it.unseenFrames }),
        )
    }

    private fun line(name: String, cells: List<String>) =
        name.padEnd(WIDTH_OF_ROW_NAMES) + cells.joinToString("") { " " + it.padStart(WIDTH_OF_CELLS) }

    private companion object {
        const val TENTH_OF_A_MILLISECOND_NS = 100_000L
        // Frames that come closer to each other than this came with the same refresh of the display.
        const val SHORTEST_REFRESH_INTERVAL_NS = 1_000_000L
        const val SHORTEST_REST_NS = 100_000_000L
        val RECENT_SPANS_NS = listOf(1_000_000_000L, 5_000_000_000L)
        // The frames of the longest recent span on a display that refreshes 240 times a second.
        const val MAXIMUM_RECENT_FRAME_COUNT = 1200

        const val NOTHING_TO_TELL = "-"
        // As in frame_statistics.rs of the Compositor, whose table is right below.
        const val WIDTH_OF_ROW_NAMES = 12
        const val WIDTH_OF_CELLS = 13
    }
}
