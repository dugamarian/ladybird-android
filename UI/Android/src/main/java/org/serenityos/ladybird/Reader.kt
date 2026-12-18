/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import org.json.JSONObject
import java.security.SecureRandom

/**
 * Reader view: the article of a page, as text and pictures without the rest of the page. Mozilla's Readability finds
 * the article (res/raw/readability.js, Apache License 2.0), in a page of the browser's own that the engine shows.
 * The page's HTML is only parsed there, never run: the reader page's Content Security Policy lets only its own scripts
 * run, and the article's pictures load, but nothing else of the site's.
 */
object Reader {
    private var readability: String? = null

    fun page(context: Context, content: Tab.PageContent): String {
        val script = readability ?: context.resources.openRawResource(R.raw.readability).use { it.readBytes().toString(Charsets.UTF_8) }.also { readability = it }
        val nonce = ByteArray(18).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
        // JSONObject.quote escapes "</", so neither string can end the script early.
        val source = JSONObject.quote(content.html)
        val url = JSONObject.quote(content.url)
        val title = JSONObject.quote(content.title)
        val readerTitle = context.getString(R.string.reader_view)
        val noArticle = JSONObject.quote(context.getString(R.string.reader_no_article))
        return """<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-$nonce'; style-src 'nonce-$nonce'; img-src https: http: data:; media-src https: http:">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>${android.text.TextUtils.htmlEncode(readerTitle)}</title>
<style nonce="$nonce">
:root { color-scheme: light dark; --text: #1f1f1f; --muted: #5f6368; --background: #fbfaf7; --link: #3b4fd1; }
@media (prefers-color-scheme: dark) { :root { --text: #e6e4df; --muted: #a8a49c; --background: #1b1b1d; --link: #a9b5ff; } }
html { background: var(--background); color: var(--text); }
body { margin: 0 auto; max-width: 38em; padding: 20px 20px 64px; font: 19px/1.6 "Noto Serif", Georgia, serif; overflow-wrap: break-word; }
header { margin-bottom: 1.5em; border-bottom: 1px solid color-mix(in srgb, var(--muted) 30%, transparent); padding-bottom: 1em; }
.site { font: 14px/1.4 sans-serif; color: var(--muted); text-transform: uppercase; letter-spacing: 0.04em; }
h1 { font: 700 1.6em/1.25 sans-serif; margin: 0.3em 0; }
.byline { font: 15px/1.4 sans-serif; color: var(--muted); }
a { color: var(--link); }
img, video, figure, picture, svg { max-width: 100%; height: auto; }
figure { margin: 1.2em 0; }
figcaption { font-size: 0.8em; color: var(--muted); }
pre, code { font-family: monospace; font-size: 0.85em; white-space: pre-wrap; }
blockquote { margin: 1em 0; padding-left: 1em; border-left: 3px solid color-mix(in srgb, var(--muted) 50%, transparent); color: var(--muted); }
table { border-collapse: collapse; display: block; overflow-x: auto; }
td, th { border: 1px solid color-mix(in srgb, var(--muted) 30%, transparent); padding: 4px 8px; }
.empty { font-family: sans-serif; color: var(--muted); text-align: center; margin-top: 30vh; }
</style>
<script nonce="$nonce">
$script
</script>
</head>
<body>
<header><div class="site"></div><h1></h1><div class="byline"></div></header>
<main></main>
<script nonce="$nonce">
(() => {
    const url = $url;
    const pageTitle = $title;
    const parsed = new DOMParser().parseFromString($source, "text/html");
    // Addresses in the article are relative to the page's, not to this one's.
    let base = parsed.querySelector("base[href]");
    const baseUrl = base ? new URL(base.getAttribute("href"), url).href : url;
    if (!base) {
        base = parsed.createElement("base");
        parsed.head.prepend(base);
    }
    base.setAttribute("href", baseUrl);
    let article = null;
    try {
        article = new Readability(parsed).parse();
    } catch (e) {
    }
    const header = document.querySelector("header");
    if (!article || !article.content) {
        header.remove();
        const empty = document.createElement("p");
        empty.className = "empty";
        empty.textContent = $noArticle;
        document.querySelector("main").replaceWith(empty);
        document.title = pageTitle || ${JSONObject.quote(readerTitle)};
        return;
    }
    document.title = article.title || pageTitle;
    header.querySelector(".site").textContent = article.siteName || new URL(url).hostname.replace(/^www\./, "");
    header.querySelector("h1").textContent = article.title || pageTitle;
    header.querySelector(".byline").textContent = article.byline || "";
    document.documentElement.lang = article.lang || parsed.documentElement.lang || "";
    if (article.dir)
        document.documentElement.dir = article.dir;
    document.querySelector("main").innerHTML = article.content;
})();
</script>
</body>
</html>
"""
    }
}
