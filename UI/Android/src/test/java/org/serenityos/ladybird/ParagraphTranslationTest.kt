/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class ParagraphTranslationTest {
    private val asked = mutableListOf<String>()

    private fun paragraph(vararg translations: Pair<String, String>, source: String = "en", target: String = "ro") =
        ParagraphTranslation(Locale.forLanguageTag(source), Locale.forLanguageTag(target)) { texts ->
            asked.addAll(texts)
            texts.map { text -> translations.toMap()[text] ?: throw AssertionError("Asked to translate \"$text\"") }
        }

    /** Runs written as "The |cat| sleeps.", where the text between "`" stays as it is. Tokens count from 1. */
    private fun runs(text: String) = text.split('|').mapIndexed { index, run ->
        ParagraphTranslation.Run(run.trim('`'), index + 1, run.startsWith('`'))
    }

    /** The translation as "1:Pisica |2:doarme", without the runs that have no text left. */
    private fun ParagraphTranslation.shown(text: String) =
        translate(runs(text)).filter { it.text.isNotEmpty() }.joinToString("|") { "${it.token}:${it.text}" }

    @Test
    fun translatesAPlainParagraphOnce() {
        val paragraph = paragraph("The cat sleeps." to "Pisica doarme.")
        assertEquals("1: Pisica doarme. ", paragraph.shown(" The cat sleeps. "))
        assertEquals(listOf("The cat sleeps."), asked)
    }

    @Test
    fun translatesTheWholeSentenceAroundALink() {
        val paragraph = paragraph(
            "The report was published by the World Health Organization on Monday." to "Raportul a fost publicat luni de Organizația Mondială a Sănătății.",
            "World Health Organization" to "Organizația Mondială a Sănătății",
            "on Monday." to "luni.",
        )
        assertEquals(
            "1:Raportul a fost publicat luni de |2:Organizația Mondială a Sănătății|3:.",
            paragraph.shown("The report was published by the |World Health Organization| on Monday."),
        )
    }

    @Test
    fun findsWordsInAnotherForm() {
        val paragraph = paragraph(
            "The government announced new taxes for companies and banks this year." to "Guvernul a anunțat noi taxe pentru companiile și băncile din acest an.",
            "companies" to "companii",
            "and" to "și",
            "banks" to "bănci",
            "this year." to "anul acesta.",
        )
        assertEquals(
            "1:Guvernul a anunțat noi taxe pentru |2:companiile|3: și |4:băncile|5: din acest an.",
            paragraph.shown("The government announced new taxes for |companies| and |banks| this year."),
        )
    }

    @Test
    fun swapsLinksWithTheirWords() {
        val paragraph = paragraph(
            "She is an American singer and actress." to "Este o cântăreață americană și actriță.",
            "She is an" to "Ea este o",
            "American" to "american",
            "singer" to "cântăreață",
            "and actress." to "și actriță.",
        )
        assertEquals("1:Este o |4:cântăreață|3: |2:americană|5: și actriță.", paragraph.shown("She is an |American| |singer| and actress."))
    }

    @Test
    fun movesALinkIntoTheTextBeforeIt() {
        val paragraph = paragraph(
            "In the 19th century the domestic cat was already common in cities." to
                "În secolul al XIX-lea, pisica domestică era deja frecventă în orașe.",
            "In the 19th century the domestic" to "În secolul al XIX-lea domestic",
            "cat" to "pisică",
            "was already common in cities." to "era deja comun în orașe.",
        )
        assertEquals(
            "1:În secolul al XIX-lea, |2:pisica|1: domestică |3:era deja frecventă în orașe.",
            paragraph.shown("In the 19th century the domestic |cat| was already common in cities."),
        )
    }

    @Test
    fun givesAnArticleThatIsGoneNoText() {
        val paragraph = paragraph("The cat sleeps." to "Pisica doarme.", "The" to "Cel", "cat" to "pisică", "sleeps." to "doarme.")
        val result = paragraph.translate(runs("The |cat| sleeps."))
        assertEquals(listOf(1, 2, 3), result.map { it.token })
        assertEquals("Pisica doarme.", result.joinToString("") { it.text })
        assertEquals("Pisica", result.single { it.token == 2 }.text)
    }

    @Test
    fun keepsPunctuationOutOfLinks() {
        val paragraph = paragraph(
            "Dogs, cats, and horses (see list)." to "Câini, pisici și cai (vezi lista).",
            "Dogs" to "Câini", "cats" to "pisici", ", and" to ", și", "horses" to "cai", "(see" to "(vezi", "list" to "listă",
        )
        assertEquals("1:Câini|2:, |3:pisici|4: și |5:cai|6: (vezi |7:lista|8:).", paragraph.shown("Dogs|, |cats|, and |horses| (see |list|)."))
    }

    @Test
    fun splitsArticlesJoinedByAnApostrophe() {
        val paragraph = paragraph(
            "The article is new." to "L'article est nouveau.", "The" to "Le", "article" to "article", "is new." to "est nouveau.", target = "fr",
        )
        assertEquals("1:L'|2:article|3: est nouveau.", paragraph.shown("The |article| is new."))
    }

    @Test
    fun keepsTextThatStaysAsItIs() {
        val paragraph = paragraph(
            "Call the open() method before you read the file." to "Apelați metoda open() înainte de a citi fișierul.",
            "Call the" to "Apelați",
        )
        assertEquals("1:Apelați metoda |2:open()|3: înainte de a citi fișierul.", paragraph.shown("Call the |`open()`| method before you read the file."))
    }

    @Test
    fun translatesAroundTextThatWasNotKept() {
        val paragraph = paragraph(
            "Call the open file method before you read." to "Apelați metoda de deschidere a fișierului înainte de a citi.",
            "Call the" to "Apelați",
            "method before you read." to "metoda înainte de a citi.",
        )
        assertEquals("1:Apelați |2:open file|3: metoda înainte de a citi.", paragraph.shown("Call the |`open file`| method before you read."))
    }

    @Test
    fun translatesTheEntriesOfAMenuOnTheirOwn() {
        val paragraph = paragraph("Home" to "Acasă", "About us" to "Despre noi", "Contact" to "Contact")
        assertEquals("1:Acasă|2:Despre noi|3:Contact", paragraph.shown("Home|About us|Contact"))
    }

    @Test
    fun keepsLinesAndNumbers() {
        val paragraph = paragraph("First line" to "Prima linie", "Second line" to "A doua linie")
        assertEquals("1:Prima linie\n\n  A doua linie\n|2:12 %", paragraph.shown("First line\n\n  Second line\n|12 %"))
    }

    @Test
    fun givesTheTranslatorAFewSentencesAtATime() {
        val sentence = "The committee led by Dr. Smith met again to discuss the results of the study. "
        val paragraph = ParagraphTranslation(Locale.ENGLISH, Locale.forLanguageTag("ro")) { texts -> asked.addAll(texts); texts }
        val text = sentence.repeat(20)
        assertEquals(text, paragraph.translate(runs(text)).single().text)
        assertTrue(asked.size in 3..5)
        assertTrue(asked.all { it.startsWith("The committee") && it.endsWith("study.") })
    }

    @Test
    fun neverLosesOrAddsWords() {
        // A translator that answers with other words, in another order and number.
        val words = listOf("alfa", "beta,", "(gama)", "delta", "epsilon.", "zeta", "eta", "10%", "de", "și")
        val random = java.util.Random(1)
        repeat(300) {
            var whole: String? = null
            val paragraph = ParagraphTranslation(Locale.ENGLISH, Locale.forLanguageTag("ro")) { texts ->
                texts.map { List(1 + random.nextInt(12)) { words[random.nextInt(words.size)] }.joinToString(" ") }.also { whole = whole ?: it.firstOrNull() }
            }
            val source = List(2 + random.nextInt(9)) { listOf("some text ", "a link", ", ", " ", " and more", "name")[random.nextInt(6)] }
                .mapIndexed { index, text -> ParagraphTranslation.Run(text, index + 1) }
            asked.clear()
            val result = paragraph.translate(source)
            assertEquals(source.map { it.token }.toSet(), result.map { it.token }.toSet())
            if (source.count { it.isTranslated } < 2)
                return@repeat
            // Either the whole translation is there, or each run was translated on its own.
            val text = result.joinToString("") { it.text }.trim()
            assertTrue(text, text == whole!!.trim() || result.map { it.token } == source.map { it.token })
        }
    }

    @Test
    fun handlesLongParagraphsWithManyLinksQuickly() {
        val source = (1..150).flatMap { listOf(ParagraphTranslation.Run(" some words of text number $it and ", 2 * it - 1), ParagraphTranslation.Run("link$it", 2 * it)) }
        val paragraph = ParagraphTranslation(Locale.ENGLISH, Locale.forLanguageTag("ro")) { it }
        val start = System.nanoTime()
        val result = paragraph.translate(source)
        assertTrue((System.nanoTime() - start) / 1_000_000 < 5000)
        assertEquals(source.map { it.text }, result.map { it.text })
    }

    @Test
    fun passesOnThatTheTranslatorFailed() {
        val paragraph = ParagraphTranslation(Locale.ENGLISH, Locale.forLanguageTag("ro")) { throw IllegalStateException() }
        assertThrows(IllegalStateException::class.java) { paragraph.translate(runs("The |cat| sleeps.")) }
    }
}
