/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.ActivityOptions
import android.content.Context
import android.icu.util.ULocale
import android.os.Build
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.textclassifier.TextClassificationManager
import android.view.textclassifier.TextLanguage
import android.view.translation.TranslationCapability
import android.view.translation.TranslationContext
import android.view.translation.TranslationManager
import android.view.translation.TranslationRequest
import android.view.translation.TranslationRequestValue
import android.view.translation.TranslationResponse
import android.view.translation.TranslationResponseValue
import android.view.translation.TranslationSpec
import android.view.translation.Translator
import androidx.annotation.RequiresApi
import java.time.DayOfWeek
import java.time.format.TextStyle
import java.util.Locale
import java.util.concurrent.Executors
import java.util.function.Consumer

/**
 * Translates pages with the translator Android has on the device (Android 12 and later), which translates without
 * sending the text anywhere. The engine splits a page into paragraphs, each a list of runs: pieces of text in the
 * paragraph's inline elements, such as links. Android translates plain text, so the runs are translated one by one,
 * which keeps the elements, though a run is translated without the rest of its sentence.
 */
@RequiresApi(Build.VERSION_CODES.S)
class PageTranslator(private val context: Context, private val replies: Replies) {
    interface Replies {
        fun languageDetected(requestId: Long, language: String?)
        fun targetLanguagesReady(requestId: Long, languages: Array<String>, needsDownload: BooleanArray, downloading: BooleanArray)
        fun translationFinished(requestId: Long, texts: Array<String>?, tokens: IntArray, keepAsIs: BooleanArray)
        fun languagesChanged()
    }

    private val manager = context.getSystemService(TranslationManager::class.java)
    private val worker = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private var openedLanguageSettings = false

    /** A session's source and target, and the system's translator for them once it's made. */
    private inner class Session(val source: String, val target: String) {
        var translator: Translator? = null
        var creating = false
        val waiting = mutableListOf<() -> Unit>()
        var closed = false
        val cancellation = CancellationSignal()

        fun withTranslator(action: (Translator?) -> Unit) {
            translator?.let { return action(it) }
            waiting.add { action(translator) }
            if (creating)
                return
            creating = true
            worker.execute {
                runCatching { create() }.onFailure {
                    Log.w(TAG, "Could not create translator: $it")
                    main.post { created(null) }
                }
            }
        }

        /** Makes the translator, on the worker, for the languages as Android lists them (such as "en", not "en-US"). */
        private fun create() {
            val capability = bestCapability(capabilities(), source, target)
            val translationContext = TranslationContext.Builder(capability?.sourceSpec ?: spec(source), capability?.targetSpec ?: spec(target)).build()
            manager.createOnDeviceTranslator(translationContext, worker) { translator ->
                main.post { created(translator) }
            }
        }

        private fun created(result: Translator?) {
            if (closed) {
                result?.destroy()
                return
            }
            translator = result
            creating = false
            val pending = waiting.toList()
            waiting.clear()
            pending.forEach { it() }
        }

        fun close() {
            closed = true
            waiting.clear()
            cancellation.cancel()
            translator?.destroy()
            translator = null
        }
    }

    private val sessions = mutableMapOf<Long, Session>()

    init {
        // The system tells when a language is downloaded or removed.
        runCatching {
            manager.addOnDeviceTranslationCapabilityUpdateListener(worker) { main.post { replies.languagesChanged() } }
        }
    }

    private fun spec(language: String) = TranslationSpec(ULocale.forLanguageTag(language), TranslationSpec.DATA_FORMAT_TEXT)

    private fun capabilities(): Set<TranslationCapability> =
        runCatching { manager.getOnDeviceTranslationCapabilities(TranslationSpec.DATA_FORMAT_TEXT, TranslationSpec.DATA_FORMAT_TEXT) }
            .onFailure { Log.w(TAG, "No translation capabilities: $it") }
            .getOrDefault(emptySet())

    /**
     * What Android can do to translate between the languages. It may list a pair more than once, such as for each region
     * of a language, and in different states: what's on the device wins, then what's downloading.
     */
    private fun bestCapability(available: Set<TranslationCapability>, source: String, target: String) = available
        .filter { sameLanguage(it.sourceSpec.locale.toLanguageTag(), source) && sameLanguage(it.targetSpec.locale.toLanguageTag(), target) }
        .minByOrNull { STATE_PREFERENCE.indexOf(it.state).let { i -> if (i < 0) Int.MAX_VALUE else i } }

    private fun sameLanguage(a: String, b: String) = ULocale.forLanguageTag(a).language == ULocale.forLanguageTag(b).language

    fun detectLanguage(requestId: Long, declared: String?, text: String) {
        worker.execute {
            var detected: String? = null
            if (text.length >= MINIMUM_SAMPLE_LENGTH) {
                runCatching {
                    val classifier = context.getSystemService(TextClassificationManager::class.java).textClassifier
                    val result = classifier.detectLanguage(TextLanguage.Request.Builder(text.take(MAXIMUM_SAMPLE_LENGTH)).build())
                    if (result.localeHypothesisCount > 0) {
                        val locale = result.getLocale(0)
                        if (result.getConfidenceScore(locale) >= MINIMUM_CONFIDENCE && locale.language != "und")
                            detected = locale.toLanguageTag()
                    }
                }
            }
            val language = detected ?: declared
            main.post { replies.languageDetected(requestId, language) }
        }
    }

    private fun targetLanguage(available: Set<TranslationCapability>, source: String, target: String): Tab.TranslationTarget? =
        when (bestCapability(available, source, target)?.state) {
            TranslationCapability.STATE_ON_DEVICE -> Tab.TranslationTarget(target, needsDownload = false, downloading = false)
            TranslationCapability.STATE_AVAILABLE_TO_DOWNLOAD -> Tab.TranslationTarget(target, needsDownload = true, downloading = false)
            TranslationCapability.STATE_DOWNLOADING -> Tab.TranslationTarget(target, needsDownload = true, downloading = true)
            else -> null
        }

    fun targetLanguages(requestId: Long, source: String, candidates: Array<String>) {
        worker.execute {
            val available = capabilities()
            val targets = candidates.mapNotNull { targetLanguage(available, source, it) }
            main.post {
                replies.targetLanguagesReady(requestId, Array(targets.size) { targets[it].language },
                    BooleanArray(targets.size) { targets[it].needsDownload }, BooleanArray(targets.size) { targets[it].downloading })
            }
        }
    }

    /** A download may have finished since the page loaded without Android notifying the listener. */
    fun checkTargetLanguage(source: String, target: String, onResult: (Tab.TranslationTarget?) -> Unit) {
        worker.execute {
            val result = targetLanguage(capabilities(), source, target)
            main.post {
                if (result != null && result.needsDownload && !result.downloading)
                    tryTranslation(source, result, onResult)
                else
                    onResult(result)
            }
        }
    }

    // Live Translate can still advertise an enabled pair as downloadable. Creating a translator
    // alone doesn't establish that it works. Try a short local sample, never the page's text.
    private fun tryTranslation(source: String, target: Tab.TranslationTarget, onResult: (Tab.TranslationTarget?) -> Unit) {
        val session = Session(source, target.language)
        val locale = Locale.forLanguageTag(source)
        val sample = listOf(DayOfWeek.MONDAY, DayOfWeek.THURSDAY).joinToString(", ") { it.getDisplayName(TextStyle.FULL, locale) }
        val timeout = Runnable {
            session.close()
            onResult(target)
        }
        fun finish(success: Boolean) {
            if (session.closed)
                return
            main.removeCallbacks(timeout)
            session.close()
            onResult(if (success) Tab.TranslationTarget(target.language, needsDownload = false, downloading = false) else target)
        }

        main.postDelayed(timeout, 8000)
        session.withTranslator { translator ->
            if (translator == null)
                return@withTranslator finish(false)
            val request = TranslationRequest.Builder()
                .setTranslationRequestValues(listOf(TranslationRequestValue.forText(sample)))
                .build()
            runCatching {
                translator.translate(request, session.cancellation, worker) { response ->
                    val value = response.translationResponseValues.get(0)
                    val success = translatedSample(sample, response.translationStatus, value?.statusCode, value?.text)
                    main.post { finish(success) }
                }
            }.onFailure { finish(false) }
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
        session.withTranslator { translator ->
            if (session.closed)
                return@withTranslator
            if (translator == null) {
                replies.translationFinished(requestId, null, IntArray(0), BooleanArray(0))
                return@withTranslator
            }
            // Each run with words goes to the translator; the others stay as they are.
            val indices = texts.indices.filter { !keepAsIs[it] && texts[it].any { c -> c.isLetter() } }
            val requests = indices.map { texts[it] }
            if (requests.isEmpty()) {
                replies.translationFinished(requestId, texts, tokens, keepAsIs)
                return@withTranslator
            }
            val request = TranslationRequest.Builder()
                .setTranslationRequestValues(requests.map { TranslationRequestValue.forText(it) })
                .build()
            val onResponse = Consumer<android.view.translation.TranslationResponse> { response ->
                val values = response.translationResponseValues
                val translated = requests.indices.map { index ->
                    values.get(index)?.takeIf { it.statusCode == TranslationResponseValue.STATUS_SUCCESS }?.text?.toString()
                }
                main.post {
                    if (session.closed)
                        return@post
                    if (translated.any { it == null }) {
                        replies.translationFinished(requestId, null, IntArray(0), BooleanArray(0))
                    } else {
                        // Runs keep their tokens; a translated run keeps the space around it, which translators drop.
                        val result = texts.copyOf()
                        indices.forEachIndexed { i, index ->
                            val original = texts[index]
                            val leading = original.takeWhile { it.isWhitespace() }
                            val trailing = original.takeLastWhile { it.isWhitespace() }
                            result[index] = leading + translated[i]!!.trim() + trailing
                        }
                        replies.translationFinished(requestId, result, tokens, keepAsIs)
                    }
                }
            }
            runCatching { translator.translate(request, session.cancellation, worker, onResponse) }.onFailure {
                Log.w(TAG, "Translation failed: $it")
                replies.translationFinished(requestId, null, IntArray(0), BooleanArray(0))
            }
        }
    }

    /** Android's settings where the languages for translating are downloaded, if the system has such a page. */
    fun openLanguageSettings() {
        val intent = manager.onDeviceTranslationSettingsActivityIntent ?: return
        runCatching {
            // Android 14 and later block an activity that a pending intent of the system starts for the app, unless the
            // app lets it start as its own, which it may while the user sees the app.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                @Suppress("DEPRECATION")
                val options = ActivityOptions.makeBasic()
                    .setPendingIntentBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
                intent.send(context, 0, null, null, null, null, options.toBundle())
            } else {
                intent.send()
            }
            openedLanguageSettings = true
        }.onFailure { Log.w(TAG, "Couldn't open the settings for translation: $it") }
    }

    /** Let the Hub resume any pending translation even if the system didn't announce the download. */
    fun refreshAfterSettings() {
        if (openedLanguageSettings) {
            openedLanguageSettings = false
            replies.languagesChanged()
        }
    }

    companion object {
        internal fun translatedSample(sample: String, status: Int, valueStatus: Int?, text: CharSequence?): Boolean {
            val result = text?.toString()?.trim()
            return status == TranslationResponse.TRANSLATION_STATUS_SUCCESS && valueStatus == TranslationResponseValue.STATUS_SUCCESS &&
                !result.isNullOrEmpty() && !result.equals(sample, ignoreCase = true)
        }

        private const val TAG = "LadybirdTranslate"
        private const val MINIMUM_SAMPLE_LENGTH = 25
        private const val MAXIMUM_SAMPLE_LENGTH = 2000
        private const val MINIMUM_CONFIDENCE = 0.7f
        private val STATE_PREFERENCE = listOf(
            TranslationCapability.STATE_ON_DEVICE, TranslationCapability.STATE_DOWNLOADING, TranslationCapability.STATE_AVAILABLE_TO_DOWNLOAD)

        /** Whether Android has a translator on the device that translates text. Call off the main thread. */
        fun isAvailable(context: Context): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S)
                return false
            val manager = context.getSystemService(TranslationManager::class.java) ?: return false
            val capabilities = runCatching { manager.getOnDeviceTranslationCapabilities(TranslationSpec.DATA_FORMAT_TEXT, TranslationSpec.DATA_FORMAT_TEXT) }.getOrNull()
            Log.w(TAG, "Translation capabilities: ${capabilities?.size} ${capabilities?.take(5)?.joinToString { "${it.sourceSpec.locale}->${it.targetSpec.locale}:${it.state}" }}")
            return !capabilities.isNullOrEmpty()
        }
    }
}
