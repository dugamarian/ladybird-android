/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.text.BreakIterator
import java.text.Normalizer
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/**
 * Translates a paragraph made of runs: pieces of text in the paragraph's inline elements, such as links.
 *
 * The translator takes plain text and doesn't say which of its words come from which run. So the paragraph is translated
 * as a whole, which gives whole sentences, and the runs are found again in the translation: most of them are translated
 * on their own as well, and get the words of the paragraph's translation that are like their own. The words of the
 * translation are never changed for it, only which run they're in may be a guess.
 *
 * [translate] translates texts, in their order, or throws.
 */
internal class ParagraphTranslation(
    private val source: Locale,
    private val target: Locale,
    private val translate: (List<String>) -> List<String>,
) {
    /** A run's [text]. Its [token] stays with the words that translate it. With [keepAsIs], its text stays as it is. */
    data class Run(val text: String, val token: Int, val keepAsIs: Boolean = false) {
        val hasLetters get() = text.any { it.isLetter() }
        val isTranslated get() = hasLetters && !keepAsIs
    }

    fun translate(runs: List<Run>): List<Run> = splitWhere(runs) { a, b -> areSeparateTexts(a, b) }.flatMap { translateTogether(it) }

    /** Whether two runs only stand next to each other, such as the entries of a menu, which a style sets apart. */
    private fun areSeparateTexts(a: Run, b: Run) =
        a.text.lastOrNull()?.let { it.isLowerCase() || it.isDigit() } == true && b.text.firstOrNull()?.isUpperCase() == true

    private fun splitWhere(runs: List<Run>, isBoundary: (Run, Run) -> Boolean): List<List<Run>> {
        val parts = mutableListOf<MutableList<Run>>()
        for (run in runs) {
            val part = parts.lastOrNull()
            if (part == null || isBoundary(part.last(), run))
                parts.add(mutableListOf(run))
            else
                part.add(run)
        }
        return parts
    }

    private fun translateTogether(runs: List<Run>): List<Run> {
        // The line breaks of preformatted text are kept, which a translation of the whole would lose.
        if (runs.count { it.isTranslated } < 2 || runs.any { '\n' in it.text } || runs.sumOf { it.text.length } > MAXIMUM_LENGTH)
            return translateSeparately(runs)
        translateAsOne(runs)?.let { return it }
        // The translator may have changed the text that must stay as it is. Then only the text around it is translated.
        return if (runs.any { it.keepAsIs })
            splitWhere(runs) { a, b -> a.keepAsIs || b.keepAsIs }.flatMap { translateTogether(it) }
        else
            translateSeparately(runs)
    }

    private fun translateSeparately(runs: List<Run>): List<Run> {
        val texts = translateTexts(runs.filter { it.isTranslated }.map { it.text }).iterator()
        return runs.map { if (it.isTranslated) it.copy(text = texts.next()) else it }
    }

    /** Translates texts that can be long or have several lines. The space around each of them, and its lines, are kept. */
    private fun translateTexts(texts: List<String>): List<String> {
        val pieces = texts.map { piecesOf(it) }
        val translated = translate(pieces.flatten().filter { it.any(Char::isLetter) }.map { it.trim() }).iterator()
        return pieces.map { ofText ->
            ofText.joinToString("") { piece ->
                if (piece.any(Char::isLetter))
                    piece.takeWhile { it.isWhitespace() } + translated.next().trim() + piece.takeLastWhile { it.isWhitespace() }
                else
                    piece
            }
        }
    }

    /** Lines, and a few sentences at a time of a long line. The pieces make up the text. */
    private fun piecesOf(text: String): List<String> {
        val pieces = mutableListOf<String>()
        var lineStart = 0
        while (lineStart < text.length) {
            val lineEnd = text.indexOf('\n', lineStart).let { if (it < 0) text.length else it + 1 }
            val line = text.substring(lineStart, lineEnd)
            lineStart = lineEnd
            if (line.length <= PIECE_LENGTH) {
                pieces.add(line)
                continue
            }
            val sentences = BreakIterator.getSentenceInstance(source).apply { setText(line) }
            var start = 0
            var end = sentences.next()
            while (end != BreakIterator.DONE) {
                if (end == line.length || (end - start >= PIECE_LENGTH && !endsInAbbreviation(line, end))) {
                    pieces.add(line.substring(start, end))
                    start = end
                }
                end = sentences.next()
            }
        }
        return pieces
    }

    /** Whether the text up to [end] may only seem to end a sentence there, as with "Dr." or "et al.". */
    private fun endsInAbbreviation(text: String, end: Int): Boolean {
        val sentence = text.substring(0, end).trimEnd()
        return sentence.endsWith('.') && sentence.dropLast(1).takeLastWhile { it.isLetter() }.length in 1..3
    }

    // --- Translating runs as one text ---

    /** A word of the translation, or a punctuation mark, from [start] to [end] in it. */
    private class Token(val start: Int, val end: Int, val text: String) {
        val isWord = text.any { it.isLetterOrDigit() }
        val key = keyOf(text)
        val weight = weightOf(text)
    }

    /** What a run's part of the translation is expected to be like. */
    private inner class Expectation(val run: Run, val ownTranslation: String?, wordsPerSourceWord: Double) {
        private val likeText = ownTranslation ?: run.text
        private val tokens = tokensOf(likeText, if (ownTranslation != null || run.keepAsIs) target else source)
        // Names and numbers often stay as they were, so the source's words count too.
        private val keys = (tokens + if (ownTranslation != null) tokensOf(run.text, source) else emptyList()).mapTo(HashSet()) { it.key }
        private val keysByStart = keys.filter { it.length >= COMMON_START }.groupBy { it.take(COMMON_START) }
        val words = tokens.count { it.isWord } * if (ownTranslation != null || run.keepAsIs) 1.0 else wordsPerSourceWord
        // Text around an element, such as "The " before a link, may have no word of its own in another language. An element
        // must have one, or it would be gone.
        val minimumWords = if (run.hasLetters && !hasSpaceAround(run)) 1 else 0
        val maximumTokens = if (run.isTranslated) (3 * words).toInt() + 8 else tokens.size + 2
        /** How well the run's own translation can be found at most. */
        val ideal = tokens.filter { it.isWord }.sumOf { it.weight }

        /** How much a token of the translation is like the run. */
        fun likeness(token: Token): Double {
            val strictness = if (run.keepAsIs) 3.0 else 1.0
            if (!token.isWord)
                return strictness * if (token.key in keys) 0.15 else -0.1
            if (token.key in keys)
                return strictness * token.weight
            if (!run.isTranslated)
                return -0.5
            // Another form of the same word, such as its plural.
            val related = keysByStart[token.key.take(COMMON_START)]?.maxOfOrNull { key ->
                key.commonPrefixWith(token.key).length.toDouble() / max(key.length, token.key.length)
            } ?: 0.0
            return if (related >= 0.6) 0.7 * token.weight else 0.0
        }

        fun lengthPenalty(words: Int) = 0.6 * abs(words - this.words) / (this.words + 1) + if (words == 0 && run.hasLetters) 0.5 else 0.0
    }

    /** Null if the runs can't be told apart in the translation. */
    private fun translateAsOne(runs: List<Run>): List<Run>? {
        val whole = runs.joinToString("") { it.text }
        val alone = runsToTranslateAlone(runs)
        val translations = translateTexts(listOf(whole) + alone.map { runs[it].text })
        val translation = translations[0]
        val ownTranslations = alone.withIndex().associate { (index, run) -> run to translations[index + 1] }

        val tokens = tokensOf(translation, target)
        val sourceWords = tokensOf(whole, source).count { it.isWord }
        val wordsPerSourceWord = tokens.count { it.isWord }.toDouble() / max(sourceWords, 1)
        val expected = runs.mapIndexed { index, run -> Expectation(run, ownTranslations[index], wordsPerSourceWord) }
        val likeness = Array(runs.size) { run -> DoubleArray(tokens.size) { token -> expected[run].likeness(tokens[token]) } }

        val ends = endsInOrder(tokens, expected, likeness) ?: return null
        val owners = IntArray(tokens.size)
        for (run in runs.indices)
            owners.fill(run, if (run == 0) 0 else ends[run - 1], ends[run])
        reorder(tokens, expected, likeness, ends, owners)
        return assemble(translation, tokens, runs, owners)
    }

    /**
     * Two runs next to each other can be told apart if one of them is translated on its own. So the longest ones, which
     * would take longest to translate a second time, aren't.
     */
    private fun runsToTranslateAlone(runs: List<Run>): List<Int> {
        val translated = runs.indices.filter { runs[it].isTranslated }
        val skipped = mutableSetOf<Int>()
        for (position in translated.indices.sortedByDescending { runs[translated[it]].text.length }) {
            if (runs[translated[position]].text.length >= SHORT_LENGTH && position - 1 !in skipped && position + 1 !in skipped)
                skipped.add(position)
        }
        return translated.filterIndexed { position, _ -> position !in skipped }
    }

    /**
     * Where each run's part of the translation ends, if the runs are in the order they were in: the parts that are most
     * like what's expected of them. Null if there's no way to give each element a word.
     */
    private fun endsInOrder(tokens: List<Token>, expected: List<Expectation>, likeness: Array<DoubleArray>): IntArray? {
        val wordsBefore = IntArray(tokens.size + 1)
        for (token in tokens.indices)
            wordsBefore[token + 1] = wordsBefore[token] + if (tokens[token].isWord) 1 else 0

        // best[end]: how good the parts of the runs so far are at best, if they end there.
        var best = DoubleArray(tokens.size + 1) { if (it == 0) 0.0 else Double.NEGATIVE_INFINITY }
        val starts = Array(expected.size) { IntArray(tokens.size + 1) }
        for ((run, expectation) in expected.withIndex()) {
            val likenessBefore = DoubleArray(tokens.size + 1)
            for (token in tokens.indices)
                likenessBefore[token + 1] = likenessBefore[token] + likeness[run][token]
            val next = DoubleArray(tokens.size + 1) { Double.NEGATIVE_INFINITY }
            for (end in 0..tokens.size) {
                for (start in end downTo max(0, end - expectation.maximumTokens)) {
                    if (best[start] == Double.NEGATIVE_INFINITY)
                        continue
                    val words = wordsBefore[end] - wordsBefore[start]
                    if (words < expectation.minimumWords)
                        continue
                    val score = best[start] + likenessBefore[end] - likenessBefore[start] - expectation.lengthPenalty(words)
                    if (score > next[end]) {
                        next[end] = score
                        starts[run][end] = start
                    }
                }
            }
            best = next
        }
        if (best[tokens.size] == Double.NEGATIVE_INFINITY)
            return null

        val ends = IntArray(expected.size)
        var end = tokens.size
        for (run in expected.indices.reversed()) {
            ends[run] = end
            end = starts[run][end]
        }
        return ends
    }

    /**
     * Lets a run have words that are elsewhere, where the translation puts them in another order, as "red car" is
     * "mașină roșie" in Romanian: The run gets the words that are like its own, and gives those it had to the run it
     * takes them from, or to one next to them.
     */
    private fun reorder(tokens: List<Token>, expected: List<Expectation>, likeness: Array<DoubleArray>, ends: IntArray, owners: IntArray) {
        fun score(run: Int, words: List<Int>) = words.sumOf { likeness[run][it] } - expected[run].lengthPenalty(words.count { tokens[it].isWord })
        // Runs that have no part, such as the space between two links, aren't in the way of others.
        val parts = expected.indices.associateWith { run -> ((if (run == 0) 0 else ends[run - 1]) until ends[run]).toList() }
        val present = expected.indices.filter { parts.getValue(it).isNotEmpty() }
        val moved = mutableSetOf<Int>()
        for ((position, run) in present.withIndex()) {
            val own = parts.getValue(run)
            val enough = 0.6 * expected[run].ideal
            // It makes no difference which words are in the text around elements.
            if (run in moved || expected[run].ownTranslation == null || hasSpaceAround(expected[run].run) || own.sumOf { likeness[run][it] } >= enough)
                continue
            // The closest runs come first, as they're likeliest.
            val others = listOf(-1, 1, -2, 2).mapNotNull { step -> present.getOrNull(position + step)?.let { step to it } }
                .filter { (_, other) -> other !in moved && expected[other].run.isTranslated }

            var bestGain = 0.3
            var best = emptyMap<Int, List<Int>>()
            for ((_, other) in others) {
                val part = parts.getValue(other)
                for (words in part.indices.flatMap { start -> (1..expected[run].words.toInt() + 1).map { part.drop(start).take(it) } }) {
                    if (!tokens[words.first()].isWord || !tokens[words.last()].isWord || words.sumOf { likeness[run][it] } < enough)
                        continue
                    for ((step, receiver) in others) {
                        if (if (words.size == part.size) receiver != other else abs(step) > 1)
                            continue
                        val changed = mapOf(run to words, other to part - words).let { it + (receiver to (it[receiver] ?: parts.getValue(receiver)) + own) }
                        val gain = changed.entries.sumOf { (changedRun, itsWords) -> score(changedRun, itsWords) - score(changedRun, parts.getValue(changedRun)) }
                        if (gain > bestGain + 1e-9) {
                            bestGain = gain
                            best = changed
                        }
                    }
                }
            }
            for ((changedRun, words) in best)
                words.forEach { owners[it] = changedRun }
            moved.addAll(best.keys)
        }
    }

    /** The runs in the translation's order. Null if text that must stay as it is was changed. */
    private fun assemble(translation: String, tokens: List<Token>, runs: List<Run>, owners: IntArray): List<Run>? {
        val result = mutableListOf<Pair<Int, Run>>()
        val used = mutableSetOf<Int>()

        fun add(run: Int, text: String, position: Int = result.size) {
            used.add(run)
            result.add(position, run to if (runs[run].keepAsIs) runs[run] else runs[run].copy(text = text))
        }

        var first = 0
        var text = translation.substring(0, tokens.firstOrNull()?.start ?: 0)
        while (first < tokens.size) {
            val owner = owners[first]
            var last = first
            while (last + 1 < tokens.size && owners[last + 1] == owner)
                ++last
            val words = translation.substring(tokens[first].start, tokens[last].end)
            if (runs[owner].keepAsIs && (owner in used || words != runs[owner].text.trim()))
                return null
            text += words

            val spaceEnd = if (last + 1 < tokens.size) tokens[last + 1].start else translation.length
            val space = translation.substring(tokens[last].end, spaceEnd)
            val nextOwner = owners.getOrNull(last + 1)
            // The space between two runs goes where it was: to the text around a link rather than into the link, or to the
            // run between two links.
            val between = nextOwner?.let { next -> (min(owner, next) + 1 until max(owner, next)).filter { it !in used && it !in owners } }.orEmpty()
            val hasRunBetween = between.any { runs[it].keepAsIs } ||
                (between.isNotEmpty() && nextOwner != null && hasSpaceAround(runs[owner]) == hasSpaceAround(runs[nextOwner]))
            when {
                hasRunBetween -> {
                    add(owner, text)
                    between.forEachIndexed { index, run -> add(run, if (index == 0) space else "") }
                    text = ""
                }
                nextOwner == null || takesSpace(runs[owner], runs[nextOwner]) -> {
                    add(owner, text + space)
                    text = ""
                }
                else -> {
                    add(owner, text)
                    text = space
                }
            }
            first = last + 1
        }
        for (run in runs.indices) {
            if (run in used)
                continue
            if (runs[run].keepAsIs && runs[run].text.isNotBlank())
                return null
            // A run that has nothing in the translation is given back empty, so that its element doesn't stay as it was. It's
            // put after the run it came after, as an image next to it stays next to it.
            add(run, "", result.indexOfLast { it.first == run - 1 } + 1)
        }
        return result.map { it.second }
    }

    /** Whether a run begins or ends with a space, which the text around an element does, and an element rarely does. */
    private fun hasSpaceAround(run: Run) = run.text.firstOrNull()?.isWhitespace() == true || run.text.lastOrNull()?.isWhitespace() == true

    /** Whether the space between two runs' words belongs to the first of them rather than the second. */
    private fun takesSpace(first: Run, second: Run): Boolean {
        if (first.keepAsIs != second.keepAsIs)
            return second.keepAsIs
        val firstHasSpace = hasSpaceAround(first)
        return if (firstHasSpace != hasSpaceAround(second)) firstHasSpace else first.text.length >= second.text.length
    }

    companion object {
        /** Finding the runs in a longer text would take too long. */
        private const val MAXIMUM_LENGTH = 8000
        /** About how much text is given to the translator at a time, which holds a few sentences. */
        private const val PIECE_LENGTH = 400
        /** A run shorter than this is always translated on its own, as it's quick and helps to find it. */
        private const val SHORT_LENGTH = 25
        /** How many letters the forms of a word have in common at least. */
        private const val COMMON_START = 4

        private val APOSTROPHES = charArrayOf('\'', '’')
        private val MARKS = Regex("\\p{M}+")

        /** What words are compared by: without their case and accents, which can differ within a sentence. */
        private fun keyOf(word: String) = Normalizer.normalize(word.lowercase(Locale.ROOT), Normalizer.Form.NFD).replace(MARKS, "")

        /** Long words say more about where a run is than short ones, which are often articles or prepositions. */
        private fun weightOf(word: String) =
            min(if (word.any { Character.isIdeographic(it.code) }) 3 * word.length else word.length, 8) / 8.0

        private fun tokensOf(text: String, locale: Locale): List<Token> {
            val tokens = mutableListOf<Token>()
            val words = BreakIterator.getWordInstance(locale).apply { setText(text) }
            var start = words.first()
            var end = words.next()
            while (end != BreakIterator.DONE) {
                // An article or a preposition may be part of the next word, as in "l'article".
                val apostrophe = text.indexOfAny(APOSTROPHES, start)
                val tokenEnd = if (apostrophe in start until end - 1) apostrophe + 1 else end
                val word = text.substring(start, tokenEnd)
                if (word.isNotBlank())
                    tokens.add(Token(start, tokenEnd, word))
                start = tokenEnd
                if (tokenEnd == end)
                    end = words.next()
            }
            return tokens
        }
    }
}
