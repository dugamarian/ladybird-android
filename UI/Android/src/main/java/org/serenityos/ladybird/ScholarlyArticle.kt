/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject
import org.jsoup.Jsoup
import org.jsoup.nodes.Document
import org.jsoup.nodes.Element
import org.jsoup.nodes.Node
import org.jsoup.nodes.TextNode
import org.jsoup.select.NodeVisitor

/** An article as a summary reads it: its text, with a "## " line at each section, and what its page says of it. */
internal class ArticleSource(
    val text: String,
    val title: String = "",
    val doi: String? = null,
    val pmid: String? = null,
    val journal: String? = null,
    val date: String? = null,
    // The page of a journal article that shows little more than its abstract, as a paywall or PubMed does.
    val abstractOnly: Boolean = false,
    val preprint: Boolean = false,
) {
    val words get() = text.split(Regex("\\s+")).count { it.any(Char::isLetterOrDigit) }

    fun withText(text: String) = ArticleSource(text, title, doi, pmid, journal, date, abstractOnly = false, preprint)
}

/**
 * Reads an article page without scripts, external resources or a second request to the publisher. Journals and
 * preprint servers describe their articles for Google Scholar (Highwire Press citation_* tags), with Dublin Core or
 * with schema.org, which tells their abstract and DOI even when the page hides them.
 */
internal object ScholarlyArticle {
    private const val HEADINGS = "h1, h2, h3, h4, h5, h6"

    // Sections that a summary is better without: the references, what links to other articles, and the like.
    private val droppedSection = Regex(
        "(?:[0-9IVX]+(?:\\.[0-9]+)*\\.?\\s*)?(?:references?(?: and notes)?|bibliography|literature cited|works cited|notes and references|" +
            "cited by|citing articles|similar articles|related articles|recommended articles|you may also like|more like this|" +
            "rights and permissions|reprints and permissions|about this article|share this article|metrics|acknowledge?ments?|" +
            "bibliografie|referin[țţt]e|mul[țţt]umiri)\\s*:?",
        RegexOption.IGNORE_CASE
    )

    private val doiPattern = Regex("10\\.\\d{4,9}/[^\\s\"'<>]+")

    // DOI prefixes of servers of articles that haven't been peer reviewed: bioRxiv and medRxiv (dated numbers, unlike
    // Cold Spring Harbor's journals), arXiv, Research Square, SSRN, Preprints.org, OSF and its PsyArXiv and SocArXiv.
    private val preprintDoi = Regex(
        "10\\.1101/(?:\\d{4}\\.\\d{2}\\.\\d{2}\\.|\\d+$)|10\\.48550/|10\\.21203/|10\\.2139/ssrn|10\\.20944/|10\\.3123[1-6]/",
        RegexOption.IGNORE_CASE
    )

    fun read(html: String): ArticleSource {
        val document = Jsoup.parse(html)
        val metas = metas(document)
        fun meta(vararg names: String) = names.firstNotNullOfOrNull { metas[it] }
        val linked = linkedData(document)
        val title = meta("citation_title", "dc.title", "og:title") ?: linked?.optString("headline")?.ifBlank { null } ?: document.title()
        val doi = (listOfNotNull(meta("citation_doi", "dc.identifier", "prism.doi", "bepress_citation_doi")) + strings(linked))
            .firstNotNullOfOrNull { doiPattern.find(it)?.value?.trimEnd('.', ',', ';', ')') }
        val pmid = meta("citation_pmid")?.takeIf { it.all(Char::isDigit) }
        val journal = meta("citation_journal_title", "prism.publicationname", "citation_conference_title")
            ?: linked?.optJSONObject("isPartOf")?.optString("name")?.ifBlank { null }
        val date = meta("citation_publication_date", "citation_date", "citation_online_date", "dc.date", "prism.publicationdate",
            "article:published_time") ?: linked?.optString("datePublished")?.ifBlank { null }
        val abstract = meta("citation_abstract", "dc.description") ?: linked?.optString("abstract")?.ifBlank { null }
        val scholarly = meta("citation_title") != null || doi != null || linked != null

        var text = text(document)
        // A page may hide its abstract behind a button, which the text then lacks, or show it as an image.
        if (abstract != null && abstract.length > 200 && !Evidence.skeleton(text).contains(Evidence.skeleton(abstract.take(160))))
            text = "## Abstract\n${Jsoup.parse(abstract).text()}\n$text".trim()
        val preprint = (doi != null && preprintDoi.containsMatchIn(doi)) || meta("citation_arxiv_id") != null ||
            journal?.let { Regex("(?i)\\b(?:bioRxiv|medRxiv|arXiv|preprints?|research square|ssrn)\\b").containsMatchIn(it) } == true
        return ArticleSource(
            text = text,
            title = title.trim(),
            doi = doi,
            pmid = pmid,
            journal = journal?.trim(),
            date = date?.trim(),
            // A short research letter still has a few thousand words, an abstract a few hundred.
            abstractOnly = scholarly && text.length < 6000,
            preprint = preprint,
        )
    }

    /** What the page says of itself, by name in lower case. The first element of a name that says something counts. */
    private fun metas(document: Document): Map<String, String> {
        val metas = HashMap<String, String>()
        for (meta in document.select("meta")) {
            val content = meta.attr("content").trim()
            if (content.isEmpty()) continue
            for (attribute in listOf("name", "property")) {
                val name = meta.attr(attribute).trim().lowercase(Locale.ROOT)
                if (name.isNotEmpty()) metas.putIfAbsent(name, content)
            }
        }
        return metas
    }

    // Every string of linked data, such as its identifier, sameAs and url, to look for a DOI in. Android's toString()
    // of JSON escapes each slash.
    private fun strings(value: Any?): List<String> = when (value) {
        is String -> listOf(value)
        is JSONObject -> value.keys().asSequence().toList().flatMap { strings(value.opt(it)) }
        is JSONArray -> (0 until value.length()).flatMap { strings(value.opt(it)) }
        else -> emptyList()
    }

    // The first schema.org description of a scholarly or other article in the page's JSON-LD, if any.
    private fun linkedData(document: Document): JSONObject? {
        fun find(value: Any?): JSONObject? = when (value) {
            is JSONArray -> (0 until value.length()).firstNotNullOfOrNull { find(value.opt(it)) }
            is JSONObject -> {
                val type = value.opt("@type")?.toString().orEmpty()
                if (Regex("(?:Scholarly|Medical|News)?Article|Report|Thesis").matches(type.trim('"', '[', ']'))) value
                else find(value.opt("@graph")) ?: find(value.opt("mainEntity"))
            }
            else -> null
        }
        return document.select("script[type=\"application/ld+json\"]").firstNotNullOfOrNull { script ->
            runCatching { find(JSONObject("{\"v\":${script.data()}}").opt("v")) }.getOrNull()
        }
    }

    private fun text(document: Document): String {
        val body = document.body()
        body.select(
            "script, style, template, noscript, nav, aside, footer, form, input, textarea, select, button, iframe, svg, dialog, " +
                "[hidden], [aria-hidden=true], [contenteditable], [role=navigation], [role=banner], [role=contentinfo], " +
                "[role=complementary], [role=doc-bibliography], [role=dialog], .references, .ref-list, .advertisement, " +
                ".social-share, .comments"
        ).remove()
        // The header of the site, but not that of the article with its title and authors.
        body.select("header").filter { header -> header.parents().none { it.normalName() == "article" || it.normalName() == "main" } }
            .forEach { it.remove() }
        // MathML spells formulas out symbol by symbol. Its TeX annotation or alternative text reads better.
        for (math in body.select("math")) {
            val tex = math.selectFirst("annotation[encoding=\"application/x-tex\"]")?.text()?.ifBlank { null }
                ?: math.attr("alttext").ifBlank { null } ?: math.text()
            math.replaceWith(TextNode(" $tex "))
        }

        val main = body.selectFirst("main, [role=main]") ?: body
        val article = main.select("[itemprop=articleBody], article, [role=article]").maxByOrNull { it.text().length }
        val root = article?.takeIf { it.text().length >= main.text().length * 2 / 5 } ?: main
        for (heading in root.select(HEADINGS).toList()) {
            if (heading.ownerDocument() != null && droppedSection.matches(heading.text().trim()))
                removeSection(heading, root)
        }

        val text = StringBuilder()
        // Unlike Element.text(), preserve paragraph boundaries, without adding spaces around inline exponents.
        root.traverse(object : NodeVisitor {
            override fun head(node: Node, depth: Int) {
                when (node) {
                    is TextNode -> text.append(node.text())
                    is Element -> when (val name = node.normalName()) {
                        "sup" -> text.append("^(")
                        "sub" -> text.append("_(")
                        "td", "th" -> Unit
                        "li" -> text.append("\n- ")
                        "h1", "h2", "h3", "h4", "h5", "h6" -> text.append("\n").append("#".repeat(name[1] - '0')).append(' ')
                        else -> if (node.isBlock || name == "br") text.append('\n')
                    }
                }
            }

            override fun tail(node: Node, depth: Int) {
                if (node is Element) {
                    when (node.normalName()) {
                        "sup", "sub" -> text.append(')')
                        "td", "th" -> text.append(" | ")
                        else -> if (node.isBlock) text.append('\n')
                    }
                }
            }
        })
        return tidy(text)
    }

    private val spaces = Regex("[ \\t\\u00A0]{2,}")
    private val bareHeading = Regex("#+")

    /** One paragraph a line, without empty lines and the spaces that adjacent elements leave. */
    fun tidy(text: CharSequence) = text.lineSequence().map { it.replace(spaces, " ").trim() }
        .filter { it.isNotEmpty() && it != "-" && !bareHeading.matches(it) }
        .joinToString("\n")

    private fun level(heading: Element) = heading.normalName()[1] - '0'

    /** Removes a heading with what comes under it, up to the next heading of its level or above. */
    private fun removeSection(heading: Element, root: Element) {
        val level = level(heading)
        val label = heading.text().trim()
        // Publishers wrap headings in elements of their own.
        var start: Element = heading
        while (start.parent() != null && start.parent() != root && start.parent()!!.text().trim() == label)
            start = start.parent()!!
        // The section of the heading is the outermost element that has no other heading of its level or above.
        var section: Element? = null
        var current = start.parent()
        while (current != null && current != root) {
            val headings = current.select(HEADINGS)
            if (headings.first() != heading || headings.drop(1).any { level(it) <= level }) break
            section = current
            current = current.parent()
        }
        if (section != null) {
            section.remove()
            return
        }
        var next: Element? = start
        while (next != null) {
            val after = next.nextElementSibling()
            next.remove()
            next = after?.takeUnless { sibling -> sibling.select(HEADINGS).any { level(it) <= level } }
        }
    }
}
