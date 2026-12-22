/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScholarlyArticleTest {
    private val paragraph = "<p>" + "The intervention lowered systolic pressure in the treated group. ".repeat(20) + "</p>"

    @Test
    fun readsTheDescriptionForGoogleScholar() {
        val article = ScholarlyArticle.read(
            """
            <html><head><title>Site | Article</title>
            <meta name="citation_title" content="Salt and blood pressure">
            <meta name="citation_doi" content="doi:10.1056/NEJMoa2105675">
            <meta name="citation_journal_title" content="N Engl J Med">
            <meta name="citation_publication_date" content="2021/09/16">
            <meta name="citation_pmid" content="34459569">
            </head><body><article>${paragraph.repeat(3)}</article></body></html>
            """
        )
        assertEquals("Salt and blood pressure", article.title)
        assertEquals("10.1056/NEJMoa2105675", article.doi)
        assertEquals("N Engl J Med", article.journal)
        assertEquals("2021/09/16", article.date)
        assertEquals("34459569", article.pmid)
        assertFalse(article.preprint)
    }

    @Test
    fun tellsPreprintsFromJournalsOfTheSamePublisher() {
        fun read(doi: String) = ScholarlyArticle.read("<meta name=\"citation_doi\" content=\"$doi\"><article>$paragraph</article>")
        assertTrue(read("10.1101/2024.03.01.582911").preprint)
        assertTrue(read("10.48550/arXiv.2401.00001").preprint)
        assertFalse(read("10.1101/gad.350123.122").preprint)
        assertTrue(ScholarlyArticle.read("<meta name=\"citation_arxiv_id\" content=\"2401.00001\"><p>x</p>").preprint)
    }

    @Test
    fun takesTheFirstDescriptionThatSaysSomething() {
        val article = ScholarlyArticle.read(
            """
            <title>Site</title><meta name="citation_title" content=" "><meta name="DC.Title" content="Salt"><meta name="dc.title" content="Pepper">
            <meta property="og:title" content="Salt | Site"><meta name="DC.Identifier" content="doi:10.1000/x"><p>x</p>
            """
        )
        assertEquals("Salt", article.title)
        assertEquals("10.1000/x", article.doi)
    }

    @Test
    fun dropsReferencesAndLinksToOtherArticlesButKeepsSections() {
        val html = """
            <header>Journal of Things · Subscribe</header>
            <main><article>
              <h1>Salt and blood pressure</h1>
              <section><h2>Methods</h2><p>We randomized 20 995 people.</p></section>
              <section><h2>Results</h2><p>Stroke rate 29.14 vs 33.65 per 1000 person-years.</p>
                <h3>Secondary outcomes</h3><p>Fewer deaths.</p></section>
              <section><h2>Competing interests</h2><p>None declared.</p></section>
              <section aria-labelledby="Bib1"><div class="c-article-section"><h2 id="Bib1">References</h2>
                <div><ol><li>Smith J. An old trial. 1999.</li></ol></div></div></section>
              <div class="title"><h2>Similar articles</h2></div><ul><li>Another article on salt</li></ul>
              <h2>Acknowledgements</h2><p>We thank the nurses.</p><p>And the patients.</p>
              <h2>Data availability</h2><p>On request.</p>
            </article></main>
            <footer>© Publisher</footer>
        """
        val text = ScholarlyArticle.read(html).text
        assertEquals(
            """
            # Salt and blood pressure
            ## Methods
            We randomized 20 995 people.
            ## Results
            Stroke rate 29.14 vs 33.65 per 1000 person-years.
            ### Secondary outcomes
            Fewer deaths.
            ## Competing interests
            None declared.
            ## Data availability
            On request.
            """.trimIndent(),
            text
        )
    }

    @Test
    fun addsAnAbstractThatThePageHides() {
        val abstract = "Background: salt substitutes might lower stroke. ".repeat(8)
        val article = ScholarlyArticle.read(
            """
            <meta name="citation_title" content="Salt"><meta name="citation_abstract" content="<p>$abstract</p>">
            <article><div hidden><p>$abstract</p></div><p>Only the first page of the article is free.</p></article>
            """
        )
        assertTrue(article.text.startsWith("## Abstract\n" + abstract.trim()))
        assertTrue(article.abstractOnly)

        val full = ScholarlyArticle.read("<meta name=\"citation_title\" content=\"Salt\"><article>${paragraph.repeat(8)}</article>")
        assertFalse(full.abstractOnly)
        // A page without a description of an article isn't one that hides an article.
        assertFalse(ScholarlyArticle.read("<p>A short blog post.</p>").abstractOnly)
    }

    @Test
    fun readsLinkedDataAndFormulas() {
        val article = ScholarlyArticle.read(
            """
            <script type="application/ld+json">{"@context":"https://schema.org","@graph":[{"@type":"WebSite","name":"x"},
              {"@type":"ScholarlyArticle","headline":"Graphs","datePublished":"2024-05-01",
               "sameAs":"https://doi.org/10.1000/xyz123","isPartOf":{"@type":"Periodical","name":"J Graphs"}}]}</script>
            <article><p>Energy is <math alttext="E=mc^2"><semantics><mrow><mi>E</mi></mrow>
            <annotation encoding="application/x-tex">E = mc^{2}</annotation></semantics></math> here.</p>$paragraph</article>
            """
        )
        assertEquals("Graphs", article.title)
        assertEquals("10.1000/xyz123", article.doi)
        assertEquals("J Graphs", article.journal)
        assertEquals("2024-05-01", article.date)
        assertTrue(article.text.startsWith("Energy is E = mc^{2} here."))
        assertNull(ScholarlyArticle.read("<p>x</p>").doi)
    }
}
