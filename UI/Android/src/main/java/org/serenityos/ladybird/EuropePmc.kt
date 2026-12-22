/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import org.json.JSONObject
import org.jsoup.Jsoup
import org.jsoup.nodes.Element
import org.jsoup.nodes.Node
import org.jsoup.nodes.TextNode
import org.jsoup.parser.Parser
import org.jsoup.select.NodeVisitor

/**
 * Europe PMC's copy of an article that a page shows only the abstract of, as PubMed and paywalls do. It has the full
 * text of the open access articles in PubMed Central and of the manuscripts that funders such as the NIH have their
 * researchers deposit, as JATS XML. It's told only the DOI or PubMed ID, and needs no key.
 */
internal class EuropePmc(private val base: String = "https://www.ebi.ac.uk/europepmc/webservices/rest/") {
    init {
        require(base.startsWith("https://") || base.startsWith("http://127.0.0.1:"))
    }

    @Volatile private var connection: HttpURLConnection? = null

    fun cancel() {
        connection?.disconnect()
    }

    /** The full text, with a "## " line at each section, or null if Europe PMC has none or can't be reached. */
    fun fullText(doi: String?, pmid: String?): String? {
        val query = when {
            doi != null -> "DOI:\"$doi\""
            pmid != null -> "EXT_ID:$pmid AND SRC:MED"
            else -> return null
        }
        return try {
            val search = get("search?format=json&resultType=lite&pageSize=1&query=" + URLEncoder.encode(query, "UTF-8"))
                ?: return null
            val result = JSONObject(search).optJSONObject("resultList")?.optJSONArray("result")?.optJSONObject(0) ?: return null
            val pmcid = result.optString("pmcid").takeIf { Regex("PMC\\d+").matches(it) } ?: return null
            if (result.optString("inEPMC") != "Y") return null
            get("$pmcid/fullTextXML")?.let(::jats)?.takeIf { it.isNotBlank() }
        } catch (_: Exception) {
            null
        }
    }

    private fun get(path: String): String? {
        val connection = URL(base + path).openConnection() as HttpURLConnection
        this.connection = connection
        try {
            // The summary waits for less, all in all.
            connection.connectTimeout = 5_000
            connection.readTimeout = 5_000
            connection.useCaches = false
            connection.instanceFollowRedirects = false
            if (connection.responseCode != 200) return null
            return connection.inputStream.use { it.readBytes().toString(Charsets.UTF_8) }
        } catch (_: IOException) {
            return null
        } finally {
            connection.disconnect()
            this.connection = null
        }
    }

    companion object {
        private val blocks = setOf(
            "p", "sec", "fig", "table-wrap", "disp-formula", "list", "def-list", "boxed-text", "title", "disp-quote", "statement",
            "abstract", "body"
        )

        // A list item or a caption holds paragraphs, which go on its line.
        private fun isBlock(element: Element) =
            element.normalName() in blocks && !(element.normalName() == "p" && element.parent()?.normalName() in setOf("list-item", "caption"))

        private fun isCitation(element: Element) = element.normalName() == "xref" && element.attr("ref-type") == "bibr"

        /** The abstract and body of a JATS article, without the references, notes and supplementary material. */
        fun jats(xml: String): String {
            val document = Jsoup.parse(xml, "", Parser.xmlParser())
            document.select("ref-list, fn-group, ack, supplementary-material, object-id, graphic, inline-graphic, media, back").remove()
            // A formula comes as both MathML and TeX, which reads better.
            for (alternatives in document.select("alternatives")) {
                val tex = alternatives.selectFirst("tex-math") ?: continue
                alternatives.children().filter { it != tex }.forEach { it.remove() }
            }
            val text = StringBuilder()
            val abstract = document.selectFirst("abstract:not([abstract-type])") ?: document.selectFirst("abstract")
            if (abstract != null) {
                text.append("\n## Abstract\n")
                write(abstract, 3, text)
            }
            document.selectFirst("body")?.let { write(it, 2, text) }
            return ScholarlyArticle.tidy(text)
        }

        private fun write(root: Element, level: Int, text: StringBuilder) {
            root.traverse(object : NodeVisitor {
                override fun head(node: Node, depth: Int) {
                    when (node) {
                        is TextNode -> text.append(node.text())
                        is Element -> when (node.normalName()) {
                            "sup" -> text.append("^(")
                            "sub" -> text.append("_(")
                            "list-item" -> text.append("\n- ")
                            "tr" -> text.append('\n')
                            "title" -> {
                                text.append('\n')
                                if (node.parent()?.normalName() == "sec") {
                                    val sections = node.parents().takeWhile { it != root }.count { it.normalName() == "sec" }
                                    text.append("#".repeat((level + sections - 1).coerceIn(2, 6))).append(' ')
                                }
                            }
                            else -> if (isCitation(node)) text.append('[') else if (isBlock(node)) text.append('\n')
                        }
                    }
                }

                override fun tail(node: Node, depth: Int) {
                    if (node !is Element) return
                    when (node.normalName()) {
                        "sup", "sub" -> text.append(')')
                        "td", "th" -> text.append(" | ")
                        "label" -> text.append(' ')
                        else -> if (isCitation(node)) text.append(']') else if (isBlock(node)) text.append('\n')
                    }
                }
            })
        }
    }
}
