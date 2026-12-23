/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import android.net.ConnectivityManager
import android.os.Handler
import android.os.Looper
import android.util.Log
import com.google.android.gms.tasks.Tasks
import com.google.mlkit.common.model.DownloadConditions
import com.google.mlkit.common.model.RemoteModelManager
import com.google.mlkit.nl.languageid.LanguageIdentification
import com.google.mlkit.nl.languageid.LanguageIdentificationOptions
import com.google.mlkit.nl.translate.TranslateLanguage
import com.google.mlkit.nl.translate.TranslateRemoteModel
import com.google.mlkit.nl.translate.Translation
import com.google.mlkit.nl.translate.TranslatorOptions
import java.util.Locale
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/**
 * Translates pages on the phone with ML Kit, which comes with the app and downloads the languages it needs itself. So it
 * depends neither on the translator that some phones have, nor on what that says about the languages it has. The text
 * isn't sent anywhere. All of it is used on the main thread.
 */
class PageTranslator(private val context: Context, private val replies: Replies) {
    /** Called on the main thread. */
    interface Replies {
        fun languageDetected(requestId: Long, language: String?)
        /** For each language, those that have to be downloaded to translate into it, and whether they are already. */
        fun targetLanguagesReady(requestId: Long, languages: Array<String>, languagesToDownload: Array<Array<String>>, downloading: BooleanArray)
        /** No texts if the translation failed. */
        fun translationFinished(requestId: Long, texts: Array<String>?, tokens: IntArray, keepAsIs: BooleanArray)
        /** A language was downloaded, or its download started or failed. */
        fun languagesChanged()
        /** Of the languages that [download] was asked for, those that aren't downloaded yet. */
        fun downloadFailed(languages: List<String>)
        /** Nothing of a page could be translated. It's told once for a page. */
        fun pageFailed()
    }

    private val main = Handler(Looper.getMainLooper())
    private val models by lazy { RemoteModelManager.getInstance() }
    private val identifier by lazy {
        LanguageIdentification.getClient(LanguageIdentificationOptions.Builder().setConfidenceThreshold(MINIMUM_CONFIDENCE).build())
    }

    /** The languages being downloaded, each with what tells its download from an earlier one. */
    private val downloads = mutableMapOf<String, Any>()
    /** The languages whose download finished since the app started, which aren't asked for again whatever ML Kit says. */
    private val downloaded = mutableSetOf<String>()

    private val sessions = mutableMapOf<Long, Session>()

    fun detectLanguage(requestId: Long, declared: String?, text: String) {
        val reply = { detected: String? ->
            // The page's own name for the language says more, such as its region.
            val isDeclared = declared != null && detected != null && TranslationLanguages.codeOf(declared) == TranslationLanguages.codeOf(detected)
            replies.languageDetected(requestId, if (detected == null || isDeclared) declared else detected)
        }
        if (text.length < MINIMUM_SAMPLE_LENGTH)
            return reply(null)
        runCatching {
            identifier.identifyLanguage(text.take(MAXIMUM_SAMPLE_LENGTH)).addOnCompleteListener { task ->
                task.exception?.let { Log.w(TAG, "Couldn't detect the language: $it") }
                reply(if (task.isSuccessful) task.result?.takeIf { it != "und" } else null)
            }
        }.onFailure {
            Log.w(TAG, "Couldn't detect the language: $it")
            reply(null)
        }
    }

    fun targetLanguages(requestId: Long, source: String, candidates: Array<String>) {
        val sourceCode = supportedCodeOf(source)
        val targets = candidates.mapNotNull { candidate -> supportedCodeOf(candidate)?.let { candidate to it } }.filter { it.second != sourceCode }
        if (sourceCode == null || targets.isEmpty())
            return replies.targetLanguagesReady(requestId, emptyArray(), emptyArray(), BooleanArray(0))
        withInstalledLanguages { installed ->
            // Every language is translated from and to English, which comes with ML Kit.
            val missing = targets.map { (_, code) -> listOf(sourceCode, code).filter { it != TranslateLanguage.ENGLISH && it !in installed } }
            replies.targetLanguagesReady(
                requestId,
                targets.map { it.first }.toTypedArray(),
                missing.map { it.toTypedArray() }.toTypedArray(),
                missing.map { languages -> languages.isNotEmpty() && languages.all { it in downloads } }.toBooleanArray(),
            )
        }
    }

    private fun withInstalledLanguages(action: (Set<String>) -> Unit) {
        runCatching {
            models.getDownloadedModels(TranslateRemoteModel::class.java).addOnCompleteListener { task ->
                task.exception?.let { Log.w(TAG, "Couldn't list the languages: $it") }
                val installed = if (task.isSuccessful) task.result.orEmpty().map { it.language } else emptyList()
                action(installed.toSet() + downloaded)
            }
        }.onFailure {
            Log.w(TAG, "Couldn't list the languages: $it")
            action(downloaded.toSet())
        }
    }

    /** Downloads languages that [Replies.targetLanguagesReady] named. */
    fun download(languages: List<String>) {
        val missing = languages.filter { it !in downloads && it !in downloaded }
        if (missing.isEmpty())
            return replies.languagesChanged()
        // Android would otherwise wait for a connection without a word.
        if (context.getSystemService(ConnectivityManager::class.java)?.activeNetwork == null)
            return replies.downloadFailed(missing)

        for (language in missing) {
            val download = Any()
            downloads[language] = download
            fun finish(error: Any?) {
                if (error == null)
                    downloaded.add(language)
                else
                    Log.w(TAG, "Couldn't download $language: $error")
                // A download that took too long may still finish later.
                val isCurrent = downloads[language] === download
                if (isCurrent)
                    downloads.remove(language)
                if (isCurrent || error == null)
                    replies.languagesChanged()
                if (isCurrent && error != null)
                    replies.downloadFailed(missing.filter { it !in downloaded })
            }
            runCatching {
                models.download(TranslateRemoteModel.Builder(language).build(), DownloadConditions.Builder().build())
                    .addOnCompleteListener { task -> finish(if (task.isSuccessful) null else task.exception ?: "cancelled") }
            }.onFailure { finish(it) }
            main.postDelayed({ if (downloads[language] === download) finish("it took too long") }, DOWNLOAD_TIMEOUT_MS)
        }
        replies.languagesChanged()
    }

    /** Translates a page, on a thread of its own, one paragraph after another. */
    private inner class Session(source: String, target: String) {
        private val lazyClient = lazy {
            Translation.getClient(
                TranslatorOptions.Builder()
                    .setSourceLanguage(requireNotNull(supportedCodeOf(source)) { "Unknown language $source" })
                    .setTargetLanguage(requireNotNull(supportedCodeOf(target)) { "Unknown language $target" })
                    .build()
            )
        }
        private val client by lazyClient
        private val worker = ThreadPoolExecutor(1, 1, 30, TimeUnit.SECONDS, LinkedBlockingQueue()).apply { allowCoreThreadTimeOut(true) }
        private val paragraphs = ParagraphTranslation(Locale.forLanguageTag(source), Locale.forLanguageTag(target)) { translateTexts(it) }

        /** The translations of short texts, which pages repeat, such as "Reply". */
        private val known = object : LinkedHashMap<String, String>(64, 0.75f, true) {
            override fun removeEldestEntry(eldest: Map.Entry<String, String>) = size > MAXIMUM_KNOWN_TEXTS
        }

        private var hasTranslated = false
        private var failures = 0
        @Volatile private var isClosed = false

        private fun translateTexts(texts: List<String>): List<String> {
            // The translator takes the texts one after another, so all of them are given to it right away.
            val pending = texts.distinct().filter { it !in known }.associateWith { client.translate(it) }
            val translations = pending.mapValues { (_, task) -> Tasks.await(task, TRANSLATION_TIMEOUT_S, TimeUnit.SECONDS) }
            return texts.map { text -> translations[text] ?: known.getValue(text) }.also {
                translations.filterKeys { it.length <= MAXIMUM_KNOWN_LENGTH }.forEach { (text, translation) -> known[text] = translation }
            }
        }

        fun translate(runs: List<ParagraphTranslation.Run>, onDone: (List<ParagraphTranslation.Run>?) -> Unit) {
            worker.execute {
                val result = runCatching { paragraphs.translate(runs) }
                if (isClosed)
                    closeClient()
                main.post {
                    if (isClosed)
                        return@post
                    onDone(result.getOrNull())
                    if (result.isSuccess) {
                        hasTranslated = true
                    } else {
                        Log.w(TAG, "Couldn't translate a paragraph: ${result.exceptionOrNull()}")
                        // One paragraph may just be odd.
                        if (++failures == 2 && !hasTranslated)
                            replies.pageFailed()
                    }
                }
            }
        }

        fun close() {
            isClosed = true
            // Nobody waits any more for the paragraph being translated and the ones after it.
            worker.shutdownNow()
            closeClient()
        }

        private fun closeClient() {
            if (lazyClient.isInitialized())
                runCatching { client.close() } // It may be closed already.
        }
    }

    fun createSession(sessionId: Long, source: String, target: String) {
        sessions[sessionId] = Session(source, target)
    }

    fun closeSession(sessionId: Long) {
        sessions.remove(sessionId)?.close()
    }

    fun translate(requestId: Long, sessionId: Long, texts: Array<String>, tokens: IntArray, keepAsIs: BooleanArray) {
        val session = sessions[sessionId] ?: return
        session.translate(texts.indices.map { ParagraphTranslation.Run(texts[it], tokens[it], keepAsIs[it]) }) { runs ->
            if (runs == null)
                replies.translationFinished(requestId, null, IntArray(0), BooleanArray(0))
            else
                replies.translationFinished(
                    requestId, runs.map { it.text }.toTypedArray(), runs.map { it.token }.toIntArray(), runs.map { it.keepAsIs }.toBooleanArray())
        }
    }

    private fun supportedCodeOf(language: String) = TranslationLanguages.codeOf(language)?.takeIf { it in supportedLanguages }
    private val supportedLanguages by lazy { TranslateLanguage.getAllLanguages().toSet() }

    companion object {
        private const val TAG = "LadybirdTranslate"
        private const val MINIMUM_SAMPLE_LENGTH = 25
        private const val MAXIMUM_SAMPLE_LENGTH = 2000
        private const val MINIMUM_CONFIDENCE = 0.7f
        private const val TRANSLATION_TIMEOUT_S = 60L
        private const val DOWNLOAD_TIMEOUT_MS = 10 * 60 * 1000L
        private const val MAXIMUM_KNOWN_TEXTS = 500
        private const val MAXIMUM_KNOWN_LENGTH = 100
        /** About how much a language takes, as ML Kit's documentation has it. */
        const val LANGUAGE_SIZE_MB = 30
    }
}

/** What ML Kit calls languages. */
internal object TranslationLanguages {
    /** Languages with another name than in the tags of pages and of Android, some of which are the old ones. */
    private val OTHER_NAMES = mapOf("iw" to "he", "in" to "id", "nb" to "no", "nn" to "no", "fil" to "tl", "cmn" to "zh", "mo" to "ro")
    /** Text in Latin letters in these, as ML Kit may detect, can't be translated. */
    private val NOT_IN_LATIN_LETTERS = setOf("ar", "bg", "el", "fa", "he", "hi", "ja", "ko", "ru", "uk", "zh")

    /** The name of a language given by a BCP 47 tag, such as "en" for "en-US". Null if there's nothing to translate it. */
    fun codeOf(tag: String): String? {
        val subtags = tag.lowercase(Locale.ROOT).split('-', '_')
        val code = OTHER_NAMES[subtags[0]] ?: subtags[0]
        return code.takeUnless { it.isEmpty() || ("latn" in subtags && it in NOT_IN_LATIN_LETTERS) }
    }
}
