/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SummaryEvidenceTest {
    private val source = Evidence.Source(
        """
        ## Results
        The risk of stroke was lower with the salt substitute than with regular salt (29.14 vs. 33.65 events per 1000 person-years; rate ratio, 0.86; 95% CI, 0.77–0.96; P = .006).
        Serum potassium rose by 10^(2) µmol per liter in 1,234 participants; the “difﬁculty” was minor.
        ## Discussion
        These findings are limited by the open-label design.
        """.trimIndent()
    )

    @Test
    fun findsQuotesWhateverTheirPunctuationAndMarkup() {
        assertEquals(Evidence.Match.Found, source.find("rate ratio 0.86; 95% CI 0.77-0.96"))
        assertEquals(Evidence.Match.Found, source.find("Serum potassium rose by 10² µmol"))
        assertEquals(Evidence.Match.Found, source.find("\"difficulty\" was minor"))
        assertEquals(Evidence.Match.Found, source.find("The risk of stroke was lower … than with regular salt"))
        assertEquals(Evidence.Match.Found, source.find("THESE FINDINGS ARE LIMITED [...] open-label design"))
        assertEquals(Evidence.Match.None, source.find(""))
        assertEquals(Evidence.Match.None, source.find("…"))
    }

    @Test
    fun tellsAChangedQuoteFromAnInventedOne() {
        assertEquals(Evidence.Match.Close, source.find("These findings are restricted by the open-label design"))
        assertEquals(Evidence.Match.Missing, source.find("Mortality was halved in the intervention group"))
    }

    @Test
    fun findsTheParagraphOfAQuote() {
        assertEquals("These findings are limited by the open-label design.", source.context("limited by the open-label"))
        assertEquals("These findings are limited by the open-label design.", source.context("These findings are restricted by the open-label design"))
        assertNull(source.context("Mortality was halved"))
    }

    @Test
    fun checksNumbersWrittenEitherWay() {
        assertEquals(emptyList<String>(), source.unsupportedNumbers("Raportul ratelor a fost 0,86 (IÎ 95%: 0,77–0,96; p = 0,006)."))
        assertEquals(emptyList<String>(), source.unsupportedNumbers("29.14 vs 33.65 per 1000; 1.234 participanți; P=.006"))
        assertEquals(listOf("0.5", "21,3"), source.unsupportedNumbers("Risk fell by 0.5 points (21,3%) in 3 of 4 sites."))
        // 0.86 isn't 86, nor 0.006 the 6 of a count.
        assertEquals(listOf("86", "0.6"), source.unsupportedNumbers("86 events, ratio 0.6"))
    }

    @Test
    fun readsNumbersOfBothConventions() {
        assertEquals(setOf("1234.5"), Evidence.values("1,234.5"))
        assertEquals(setOf("1234.5"), Evidence.values("1.234,5"))
        assertEquals(setOf("1.234", "1234"), Evidence.values("1,234"))
        assertEquals(setOf("0.05"), Evidence.values("0.05"))
        assertEquals(setOf("0.001"), Evidence.values(".001"))
        assertEquals(setOf("1234567"), Evidence.values("1,234,567"))
    }
}
