/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class EuropePmcTest {
    private val xml = """
        <?xml version="1.0" encoding="UTF-8"?>
        <article xmlns:mml="http://www.w3.org/1998/Math/MathML" xmlns:xlink="http://www.w3.org/1999/xlink" article-type="research-article">
        <front><article-meta><article-id pub-id-type="pmcid">PMC123</article-id>
        <title-group><article-title>Salt</article-title></title-group>
        <abstract abstract-type="graphical"><p>Graphical abstract.</p></abstract>
        <abstract><sec><title>Background</title><p>Salt raises pressure.</p></sec>
        <sec><title>Results</title><p>RR 0.86 (95% CI 0.77–0.96).</p></sec></abstract>
        </article-meta></front>
        <body>
        <sec><title>Introduction</title><p>Stroke is common<xref ref-type="bibr" rid="R1">1</xref>.</p></sec>
        <sec><title>Methods</title><sec><title>Participants</title><p>We enrolled 20 995 people aged ≥60 years.</p>
        <list><list-item><p>Village A</p></list-item><list-item><p>Village B</p></list-item></list></sec></sec>
        <sec><title>Results</title><p>Potassium rose by 10<sup>2</sup> µmol (Fig. <xref ref-type="fig" rid="F1">1</xref>).</p>
        <disp-formula><alternatives><mml:math><mml:mi>x</mml:mi></mml:math><tex-math>x^2</tex-math></alternatives></disp-formula>
        <fig id="F1"><label>Figure 1</label><caption><p>Stroke over time.</p></caption><graphic xlink:href="f1.jpg"/></fig>
        <table-wrap><label>Table 1</label><caption><p>Outcomes</p></caption><table><thead><tr><th>Outcome</th><th>RR</th></tr></thead>
        <tbody><tr><td>Stroke</td><td>0.86</td></tr></tbody></table></table-wrap>
        <supplementary-material><p>Supplementary data.</p></supplementary-material>
        </sec>
        </body>
        <back><ack><p>Thanks.</p></ack><ref-list><ref id="R1"><mixed-citation>Old study.</mixed-citation></ref></ref-list></back>
        </article>
    """.trimIndent()

    private val text = """
        ## Abstract
        ### Background
        Salt raises pressure.
        ### Results
        RR 0.86 (95% CI 0.77–0.96).
        ## Introduction
        Stroke is common[1].
        ## Methods
        ### Participants
        We enrolled 20 995 people aged ≥60 years.
        - Village A
        - Village B
        ## Results
        Potassium rose by 10^(2) µmol (Fig. 1).
        x^2
        Figure 1 Stroke over time.
        Table 1 Outcomes
        Outcome | RR |
        Stroke | 0.86 |
    """.trimIndent()

    @Test
    fun readsTheAbstractAndBodyOfJats() {
        assertEquals(text, EuropePmc.jats(xml))
    }

    @Test
    fun findsTheFullTextByDoiOrPubMedId() {
        FakeServer { request ->
            when (request.path) {
                "/search?format=json&resultType=lite&pageSize=1&query=DOI%3A%2210.1056%2Fx%22" ->
                    200 to """{"resultList":{"result":[{"pmid":"1","pmcid":"PMC123","inEPMC":"Y","isOpenAccess":"Y"}]}}"""
                "/search?format=json&resultType=lite&pageSize=1&query=EXT_ID%3A2+AND+SRC%3AMED" ->
                    200 to """{"resultList":{"result":[{"pmid":"2","inEPMC":"N"}]}}"""
                "/PMC123/fullTextXML" -> 200 to xml
                else -> 404 to ""
            }
        }.use { server ->
            val europePmc = EuropePmc(server.url)
            assertEquals(text, europePmc.fullText("10.1056/x", "1"))
            assertNull(europePmc.fullText(null, "2"))
            assertNull(europePmc.fullText("10.1056/unknown", null))
            assertNull(europePmc.fullText(null, null))
        }
        val closed = FakeServer { 200 to "" }.let { it.close(); it.url }
        assertNull(EuropePmc(closed).fullText("10.1056/x", null))
    }
}
