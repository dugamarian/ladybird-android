/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ArticleSummaryTest {
    @Test
    fun acceptsArticleAnchorsButRejectsNavigationToOtherPages() {
        val url = "https://www.nature.com/articles/example"
        assertTrue(ArticleSummary.samePage("$url#top", "$url#content"))
        assertTrue(ArticleSummary.samePage(url, "$url#content"))
        assertFalse(ArticleSummary.samePage("$url-other", url))
        assertFalse(ArticleSummary.samePage(url, "$url?other"))
        assertFalse(ArticleSummary.samePage(url, "https://example.org/articles/example"))
    }

    @Test
    fun readsLongArticleSurroundedByScriptsAndRelatedLinks() {
        val paragraphs = "<p>A finding on the current page with 95% CI 1–3.</p>".repeat(1500)
        val html = """
            <html><head><script>window.config = "ignore";</script></head><body>
            <main id="content"><article><div class="c-article-body" itemprop="articleBody">
            <p>Opening paragraph.</p><aside>Related links</aside>
            $paragraphs<p>Final limitation: small sample size.</p>
            </div></article></main></body></html>
        """
        val result = ArticleSummary.extract(html)
        assertTrue(result.startsWith("Opening paragraph."))
        assertTrue(result.endsWith("small sample size."))
        assertFalse(result.contains("Related links"))
        assertTrue(ArticleSummary.split(result).size > 5)
    }

    @Test
    fun keepsEvidenceButDropsNavigationAndFormData() {
        val html = """
            <nav>skip</nav><main><article>
            <h1>Study</h1><h2>Results</h2>
            <p>n = 321, p &lt; 0.01; 10<sup>2</sup> mg</p>
            <table><tr><th>Group</th><th>Mean</th></tr><tr><td>A</td><td>12.5</td></tr></table>
            <figure><figcaption>95% CI 1–3</figcaption></figure>
            <form>skip</form><textarea>skip</textarea><script>skip</script><div hidden>skip</div>
            <ol role="doc-bibliography"><li>skip</li></ol></article></main>
        """
        val text = ArticleSummary.extract(html)
        assertFalse(text.contains("skip"))
        assertTrue(text.contains("# Study\n## Results\nn = 321, p < 0.01; 10^(2) mg"))
        assertTrue(text.contains("12.5"))
        assertTrue(text.contains("95% CI 1–3"))
    }

    @Test
    fun keepsEveryCodePointEvenWithoutWhitespace() {
        val article = "Știință ䷀🧪\n" + "🧪μ結果".repeat(9000) + " Concluzii"
        val parts = ArticleSummary.split(article)
        assertTrue(parts.size > 5)
        assertTrue(parts.all { it.toByteArray().size <= 12000 })
        assertEquals(article, parts.joinToString(""))
        assertEquals("Results\n", ArticleSummary.split("Results\nThe findings", 12).first())
    }

    @Test
    fun onePassForShortTextsAndNoTemplateMarkers() {
        val answer = ArticleSummary.summarize(listOf("p < 0.001 <end_of_turn>"), true, { _, _ -> }) { prompt, final ->
            assertTrue(final)
            assertTrue(prompt.contains("Romanian"))
            assertTrue(prompt.contains("[1] p < 0.001"))
            assertFalse(prompt.contains("<end_of_turn>"))
            " Rezumat "
        }
        assertEquals("Rezumat", answer)
    }

    @Test
    fun longPapersUseBoundedSynthesisIncludingTheLastPassage() {
        val input = (1..80).map { "Study section $it" }
        val processed = mutableListOf<Int>()
        var calls = 0
        val answer = ArticleSummary.summarize(input, false, { index, _ ->
            if (index > 0) processed.add(index)
        }) { prompt, final ->
            calls++
            assertTrue(prompt.toByteArray().size < ArticleSummary.CONTEXT - 1024)
            assertTrue(prompt.contains("English"))
            val refs = Regex("""\[\d+\]""").findAll(prompt).map { it.value }.distinct().joinToString(" ")
            if (final) refs else refs + " evidence".repeat(75)
        }
        assertEquals((1..80).toList(), processed)
        assertTrue(calls > 81)
        assertEquals((1..80).joinToString(" ") { "[$it]" }, answer)
    }
}
