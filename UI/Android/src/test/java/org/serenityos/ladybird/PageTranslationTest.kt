/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.view.translation.TranslationResponse
import android.view.translation.TranslationResponseValue
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

class PageTranslationTest {
    private val ready = Tab.TranslationTarget("ro-RO", needsDownload = false, downloading = false)
    private val missing = Tab.TranslationTarget("ro-RO", needsDownload = true, downloading = false)
    private val downloading = Tab.TranslationTarget("ro-RO", needsDownload = true, downloading = true)

    private fun page(target: Tab.TranslationTarget) = Tab.TranslationState(
        offered = true, translated = false, targets = listOf(target), source = "en-US", target = null)

    @Test
    fun onlyARealTranslationOverridesTheDownloadOffer() {
        val sample = "lundi, jeudi"
        val ok = TranslationResponse.TRANSLATION_STATUS_SUCCESS
        val translated = TranslationResponseValue.STATUS_SUCCESS
        assertTrue(PageTranslator.translatedSample(sample, ok, translated, "luni, joi"))
        for (text in listOf(null, " ", " Lundi, jeudi "))
            assertFalse(PageTranslator.translatedSample(sample, ok, translated, text))
        assertFalse(PageTranslator.translatedSample(sample, ok, null, null))
        assertFalse(PageTranslator.translatedSample(sample, ok, TranslationResponseValue.STATUS_ERROR, "error"))
        assertFalse(PageTranslator.translatedSample(sample, TranslationResponse.TRANSLATION_STATUS_UNKNOWN_ERROR, translated, "error"))
    }

    @Test
    fun usesTheInstalledPairWhenTheDownloadNotificationWasMissed() {
        for (cached in listOf(missing, downloading)) {
            lateinit var reply: (Tab.TranslationTarget?) -> Unit
            val results = mutableListOf<Tab.TranslationTarget?>()
            page(cached).checkTarget("ro-RO", { source, target, callback ->
                assertEquals("en-US", source)
                assertEquals("ro-RO", target)
                reply = callback
            }) { results.add(it) }
            assertEquals(0, results.size)
            reply(ready)
            assertEquals(listOf(ready), results)
        }
    }

    @Test
    fun returnsTheCurrentDownloadStateOrNullIfThePairIsNoLongerSupported() {
        for (available in listOf(null, missing, downloading)) {
            val results = mutableListOf<Tab.TranslationTarget?>()
            page(missing).checkTarget("ro-RO", { _, _, reply -> reply(available) }) { results.add(it) }
            assertEquals(listOf(available), results)
        }
    }

    @Test
    fun startsImmediatelyIfThePairIsAlreadyKnownToBeInstalled() {
        var result: Tab.TranslationTarget? = null
        page(ready).checkTarget("ro-RO", { _, _, _ -> error("Unnecessary lookup") }) { result = it }
        assertSame(ready, result)
    }

    @Test
    fun ignoresALanguageThatIsNoLongerOffered() {
        page(missing).checkTarget("de", { _, _, _ -> error("Unexpected lookup") }) { error("Unexpected translation") }
    }
}
