/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.SocketTimeoutException
import java.net.URL
import java.net.URLEncoder
import org.json.JSONException
import org.json.JSONObject

/**
 * Google's Gemini API, which a key from Google AI Studio lets anyone use without paying, within limits per model and
 * per minute and day. Google changes which models those are, and their limits, so the client asks the API for the
 * models it has.
 */
internal class GeminiClient(
    private val key: String,
    private val base: String = "https://generativelanguage.googleapis.com/v1beta/",
) {
    class Model(val id: String, val inputTokens: Int)

    enum class Problem { Key, RateLimited, DailyLimit, Unavailable, Declined, Network, Other }

    class Failure(val problem: Problem, message: String, val retryAfterMillis: Long = 0, val code: Int = 0) : Exception(message)

    class Reply(val text: String, val finishReason: String)

    init {
        require(base.startsWith("https://") || base.startsWith("http://127.0.0.1:"))
    }

    /** A request, for another thread to cancel. */
    class Call {
        @Volatile internal var connection: HttpURLConnection? = null
        @Volatile private var canceled = false

        fun cancel() {
            canceled = true
            connection?.disconnect()
        }

        internal fun checkActive() {
            if (canceled) throw Failure(Problem.Other, "Canceled")
        }
    }

    /** Connects to the API before there's something to ask, for the first request to go out at once. */
    fun connect() {
        runCatching {
            val connection = URL(URL(base), "/generate_204").openConnection() as HttpURLConnection
            connection.connectTimeout = 5_000
            connection.readTimeout = 5_000
            // Its answer is empty, and the connection stays open for the next request.
            connection.inputStream.close()
        }
    }

    /** The models that can summarize text, in the order to ask them. */
    fun models(call: Call = Call()): List<Model> {
        val models = mutableListOf<Model>()
        var page = ""
        do {
            val query = "models?pageSize=1000" + if (page.isEmpty()) "" else "&pageToken=" + URLEncoder.encode(page, "UTF-8")
            val json = parse(send(call, "GET", query, null) { it.readBytes().toString(Charsets.UTF_8) })
            val list = json.optJSONArray("models") ?: break
            for (i in 0 until list.length()) {
                val model = list.optJSONObject(i) ?: continue
                val methods = model.optJSONArray("supportedGenerationMethods") ?: continue
                if ((0 until methods.length()).any { methods.optString(it) == "generateContent" })
                    models.add(Model(model.optString("name").removePrefix("models/"), model.optInt("inputTokenLimit", 0)))
            }
            page = json.optString("nextPageToken")
        } while (page.isNotEmpty())
        return rank(models)
    }

    /** The answer, which arrives in parts: [progress] gets what there is of it after each. */
    fun generate(model: String, request: JSONObject, call: Call = Call(), progress: (String) -> Unit = {}): Reply {
        val text = StringBuilder()
        var finishReason = ""
        var answered = false
        send(call, "POST", "models/${URLEncoder.encode(model, "UTF-8")}:streamGenerateContent?alt=sse", request.toString()) { input ->
            input.bufferedReader().forEachLine { line ->
                call.checkActive()
                if (!line.startsWith("data:")) return@forEachLine
                val json = parse(line.removePrefix("data:"))
                json.optJSONObject("error")?.let { throw failure(it.optInt("code", 500), json.toString()) }
                json.optJSONObject("promptFeedback")?.optString("blockReason")?.takeIf { it.isNotEmpty() }?.let {
                    throw Failure(Problem.Declined, it)
                }
                val candidate = json.optJSONArray("candidates")?.optJSONObject(0) ?: return@forEachLine
                answered = true
                candidate.optString("finishReason").takeIf { it.isNotEmpty() }?.let { finishReason = it }
                val parts = candidate.optJSONObject("content")?.optJSONArray("parts") ?: return@forEachLine
                for (i in 0 until parts.length()) {
                    val part = parts.optJSONObject(i) ?: continue
                    // A thinking model can return a summary of its thoughts, which isn't the answer.
                    if (!part.optBoolean("thought")) text.append(part.optString("text"))
                }
                progress(text.toString())
            }
        }
        if (!answered) throw Failure(Problem.Other, "No candidate")
        return Reply(text.toString(), finishReason)
    }

    private fun parse(text: String) = try {
        JSONObject(text)
    } catch (_: JSONException) {
        throw Failure(Problem.Other, "Unreadable response")
    }

    private fun <T> send(call: Call, method: String, path: String, body: String?, read: (InputStream) -> T): T {
        val connection = URL(base + path).openConnection() as HttpURLConnection
        var connected = false
        try {
            call.connection = connection
            // One canceled before this had no connection to close.
            call.checkActive()
            connection.requestMethod = method
            // This is for each address of the host, and the first may be an IPv6 one on a network where that's broken.
            connection.connectTimeout = 5_000
            // The race that a model is in lets go of it well before.
            connection.readTimeout = 60_000
            connection.useCaches = false
            connection.instanceFollowRedirects = false
            // Unlike the URL, a header doesn't end up in the logs of proxies.
            connection.setRequestProperty("x-goog-api-key", key)
            // Compression could hold back the parts of an answer.
            connection.setRequestProperty("Accept-Encoding", "identity")
            if (body != null) {
                val bytes = body.toByteArray()
                connection.doOutput = true
                connection.setFixedLengthStreamingMode(bytes.size)
                connection.setRequestProperty("Content-Type", "application/json; charset=utf-8")
                connection.connect()
                connected = true
                connection.outputStream.use { it.write(bytes) }
            }
            val code = connection.responseCode
            if (code !in 200..299)
                throw failure(code, connection.errorStream?.use { it.readBytes().toString(Charsets.UTF_8) }.orEmpty())
            return connection.inputStream.use(read)
        } catch (e: SocketTimeoutException) {
            // Reached but silent, it is the model that is stuck and not the network.
            throw Failure(if (connected) Problem.Unavailable else Problem.Network, "No answer in time")
        } catch (e: IOException) {
            call.checkActive()
            throw Failure(Problem.Network, e.message.orEmpty())
        } finally {
            connection.disconnect()
            call.connection = null
        }
    }

    companion object {
        private val unsuitable = Regex("image|tts|audio|live|embedding|robotics|computer-use|native|thinking|vision|-8b|aqa")
        // Little or no free use, or slow by design.
        private val heavy = Regex("pro|ultra|carbon|argon|neon|deep")
        private val preview = Regex("preview|exp")
        // What names another release of a model rather than another model.
        private val release = Regex("-(?:latest|\\d{3}|(?:preview|exp).*)$")

        // An alias such as gemini-flash-latest has no version, and stands for a model that the list has too.
        private fun version(id: String) = Regex("gemini-(\\d+(?:\\.\\d+)?)").find(id)?.groupValues?.get(1)?.toDoubleOrNull() ?: 0.0

        /**
         * The models to ask for a summary, in the order to ask them. The Flash-Lite ones come first: they begin to write
         * within seconds, as they hardly think before, and have the most free use by far. The larger models follow for
         * when those are overloaded, first one of each kind. Within a kind, the newest comes first.
         */
        fun rank(models: List<Model>): List<Model> {
            val suitable = models.filter { it.id.startsWith("gemini-") && !unsuitable.containsMatchIn(it.id) }
                .sortedWith(compareBy<Model>({ -version(it.id) }, { preview.containsMatchIn(it.id) }, { it.id.length }, { it.id }))
                .distinctBy { it.id.replace(release, "") }
            fun kind(matches: (String) -> Boolean) = suitable.filter { matches(it.id) }
                .let { kind -> kind.filter { version(it.id) > 0 }.ifEmpty { kind } }
            val lite = kind { "flash-lite" in it }
            // The smallest of the Gemini 4 generation, which has no Flash.
            val small = kind { "hydrogen" in it } + kind { "helium" in it }
            val flash = kind { "flash" in it && "lite" !in it }
            val first = lite.take(2) + small.take(1) + flash.take(1)
            return (first + lite + small + flash).distinct().take(8)
                // Google may name the next ones otherwise.
                .ifEmpty { suitable.sortedBy { heavy.containsMatchIn(it.id) }.take(4) }
        }

        /** What an error response means for the summary, with Google's explanation, which holds no page data. */
        fun failure(code: Int, body: String): Failure {
            val error = runCatching { JSONObject(body).getJSONObject("error") }.getOrNull()
            val message = error?.optString("message")?.ifBlank { null } ?: "HTTP $code"
            val status = error?.optString("status").orEmpty()
            var invalidKey = false
            var daily = message.contains("limit: 0")
            var retry = 0L
            val details = error?.optJSONArray("details")
            for (i in 0 until (details?.length() ?: 0)) {
                val detail = details!!.optJSONObject(i) ?: continue
                if (detail.optString("reason").startsWith("API_KEY")) invalidKey = true
                detail.optString("retryDelay").removeSuffix("s").toDoubleOrNull()?.let { retry = (it * 1000).toLong() }
                val violations = detail.optJSONArray("violations")
                for (j in 0 until (violations?.length() ?: 0)) {
                    val violation = violations!!.optJSONObject(j) ?: continue
                    // A model without free use has a limit of 0.
                    if (violation.optString("quotaId").contains("PerDay") || violation.optString("quotaValue") == "0")
                        daily = true
                }
            }
            return when {
                invalidKey || code == 401 || (code == 403 && status == "PERMISSION_DENIED") -> Failure(Problem.Key, message, code = code)
                code == 429 && daily -> Failure(Problem.DailyLimit, message)
                code == 429 -> Failure(Problem.RateLimited, message, retry)
                code >= 500 -> Failure(Problem.Unavailable, message, retry)
                else -> Failure(Problem.Other, message, code = code)
            }
        }
    }
}
