/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.text.Normalizer
import java.util.Locale

/**
 * Checks a summary against the text it summarizes, as a model can misquote or invent a figure. A quote is found if its
 * letters and digits occur in the text in that order, whatever the whitespace, dashes, quotation marks or markup.
 */
internal object Evidence {
    enum class Match { Found, Close, Missing, None }

    fun skeleton(text: String): String {
        val normal = Normalizer.normalize(text, Normalizer.Form.NFKC).lowercase(Locale.ROOT)
        val result = StringBuilder(normal.length)
        for (c in normal) {
            when {
                // Romanian is written with both the comma and the cedilla below s and t.
                c == 'ş' -> result.append('ș')
                c == 'ţ' -> result.append('ț')
                c.isLetterOrDigit() -> result.append(c)
            }
        }
        return result.toString()
    }

    private fun words(text: String) =
        Normalizer.normalize(text, Normalizer.Form.NFKC).lowercase(Locale.ROOT).split(Regex("[^\\p{L}\\p{N}]+")).filter { it.isNotEmpty() }

    private fun pairs(text: String) = words(text).windowed(2).map { it.joinToString(" ") }.toSet()

    // A number as the document may write it: 1,234.5 or 1.234,5, and .001 for 0.001.
    private val number = Regex("(?<![\\p{L}\\d.,])(?:\\d+(?:[.,]\\d+)*|[.,]\\d+)")

    /**
     * The values that a number may stand for. Romanian writes 1.234,5 for English 1,234.5, so a single separator
     * between a digit and three more, as in 1,234, may be either. Otherwise the last separator is the decimal one.
     */
    fun values(token: String): Set<String> {
        val digits = if (token[0] == '.' || token[0] == ',') "0$token" else token
        val separators = digits.filter { it == '.' || it == ',' }
        val candidates = when {
            separators.isEmpty() -> listOf(digits)
            separators.toSet().size == 2 -> {
                val decimal = separators.last()
                listOf(digits.replace((if (decimal == '.') "," else "."), "").replace(decimal, '.'))
            }
            separators.length > 1 -> listOf(digits.replace(separators.substring(0, 1), ""))
            Regex("[1-9]\\d{0,2}[.,]\\d{3}").matches(digits) -> listOf(digits.replace(separators[0], '.'), digits.replace(separators, ""))
            else -> listOf(digits.replace(separators[0], '.'))
        }
        return candidates.mapNotNull { it.toBigDecimalOrNull()?.stripTrailingZeros()?.toPlainString() }.toSet().ifEmpty { setOf(token) }
    }

    class Source(val text: String) {
        private val skeleton = skeleton(text)
        private val numbers by lazy { number.findAll(text).flatMap { values(it.value) }.toHashSet() }
        private val paragraphs by lazy { text.lines().filter { it.isNotBlank() }.map { Triple(it, skeleton(it), pairs(it)) } }

        // What a model leaves out of a quote, in the middle or at the ends.
        private fun fragments(quote: String) =
            quote.split(Regex("\\[(?:\\.\\.\\.|…)]|\\.\\.\\.|…")).map(::skeleton).filter { it.length >= 6 }

        // The paragraph that has most of the word pairs of a quote that a model changed a word or two of, and the share.
        private fun closest(quote: String): Pair<String, Double>? {
            val quoted = pairs(quote)
            if (quoted.size < 4) return null
            return paragraphs.map { (paragraph, _, pairs) -> paragraph to quoted.count { it in pairs }.toDouble() / quoted.size }
                .maxByOrNull { it.second }
        }

        fun find(quote: String): Match {
            val fragments = fragments(quote)
            if (fragments.isEmpty()) return Match.None
            if (fragments.all { skeleton.contains(it) }) return Match.Found
            return if ((closest(quote)?.second ?: 0.0) >= 0.7) Match.Close else Match.Missing
        }

        /** The paragraph that a quote comes from, to read it in its context. */
        fun context(quote: String): String? {
            val fragment = fragments(quote).maxByOrNull { it.length } ?: return null
            paragraphs.firstOrNull { it.second.contains(fragment) }?.let { return it.first }
            return closest(quote)?.takeIf { it.second >= 0.5 }?.first
        }

        /**
         * The numbers of a claim that the text doesn't have, which the reader needs to check: a model may round,
         * compute or invent them. Counts up to 12 are left out, as a text may spell them out, but not percentages.
         */
        fun unsupportedNumbers(claim: String): List<String> = number.findAll(claim)
            .filterNot { match ->
                val count = match.value.length <= 2 && match.value.all(Char::isDigit) && match.value.toInt() <= 12
                count && !claim.substring(match.range.last + 1).trimStart().startsWith("%")
            }
            .map { it.value }
            .filterNot { token -> values(token).any { it in numbers } }
            .distinct().toList()
    }
}
