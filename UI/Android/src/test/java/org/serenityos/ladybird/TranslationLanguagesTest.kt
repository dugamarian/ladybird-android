/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TranslationLanguagesTest {
    @Test
    fun takesTheLanguageOfATag() {
        assertEquals("en", TranslationLanguages.codeOf("en-US"))
        assertEquals("ro", TranslationLanguages.codeOf("RO"))
        assertEquals("zh", TranslationLanguages.codeOf("zh-Hans-CN"))
        assertEquals("pt", TranslationLanguages.codeOf("pt_BR"))
    }

    @Test
    fun knowsOtherNamesOfALanguage() {
        assertEquals("he", TranslationLanguages.codeOf("iw-IL"))
        assertEquals("id", TranslationLanguages.codeOf("in"))
        assertEquals("no", TranslationLanguages.codeOf("nb-NO"))
        assertEquals("tl", TranslationLanguages.codeOf("fil"))
    }

    @Test
    fun leavesOutTextInUnusualLetters() {
        assertNull(TranslationLanguages.codeOf("ru-Latn"))
        assertEquals("tr", TranslationLanguages.codeOf("tr-Latn"))
        assertNull(TranslationLanguages.codeOf(""))
    }
}
