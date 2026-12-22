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
 * models it has and the summary moves on to the next when one is used up.
 */
internal class GeminiClient(
    private val key: String,
    private val base: String = "https://generativelanguage.googleapis.com/v1beta/",
    // How long a model may stay silent, while it reads and thinks or between two parts of its answer.
    private val silenceMillis: Int = 60_000,
) {
    class Model(val id: String, val inputTokens: Int)

    enum class Problem { Key, RateLimited, DailyLimit, Unavailable, Declined, Network, Other }

    class Failure(val problem: Problem, message: String, val retryAfterMillis: Long = 0, val code: Int = 0) : Exception(message)

    class Reply(val text: String, val finishReason: String)

    init {
        require(base.startsWith("https://") || base.startsWith("http://127.0.0.1:"))
    }

    @Volatile private var connection: HttpURLConnection? = null
    @Volatile var canceled = false
        private set

    fun cancel() {
        canceled = true
        connection?.disconnect()
    }

    /** The models that can summarize text, the likeliest to give a good summary for free first. */
    fun models(): List<Model> {
        val models = mutableListOf<Model>()
        var page = ""
        do {
            val query = "models?pageSize=1000" + if (page.isEmpty()) "" else "&pageToken=" + URLEncoder.encode(page, "UTF-8")
            val json = parse(call("GET", query, null) { it.readBytes().toString(Charsets.UTF_8) })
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
    fun generate(model: String, request: JSONObject, progress: (String) -> Unit = {}): Reply {
        val text = StringBuilder()
        var finishReason = ""
        var answered = false
        call("POST", "models/${URLEncoder.encode(model, "UTF-8")}:streamGenerateContent?alt=sse", request.toString()) { input ->
            input.bufferedReader().forEachLine { line ->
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

    private fun <T> call(method: String, path: String, body: String?, read: (InputStream) -> T): T {
        if (canceled) throw Failure(Problem.Other, "Canceled")
        val connection = URL(base + path).openConnection() as HttpURLConnection
        this.connection = connection
        var connected = false
        try {
            connection.requestMethod = method
            connection.connectTimeout = 20_000
            connection.readTimeout = silenceMillis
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
            throw Failure(if (canceled) Problem.Other else Problem.Network, e.message.orEmpty())
        } finally {
            connection.disconnect()
            this.connection = null
        }
    }

    companion object {
        private val unsuitable = Regex("image|tts|audio|live|embedding|robotics|computer-use|native|thinking|vision|-8b|aqa")
        private val preview = Regex("preview|exp")

        private fun version(id: String) =
            if (id.endsWith("-latest")) Double.MAX_VALUE
            else Regex("gemini-(\\d+(?:\\.\\d+)?)").find(id)?.groupValues?.get(1)?.toDoubleOrNull() ?: 0.0

        /**
         * Flash models first, newest first, as the Pro models have little or no free use. Flash-Lite models come last:
         * they're weaker, but each model has limits of its own, and theirs are the highest.
         */
        fun rank(models: List<Model>): List<Model> = models
            .filter { it.id.startsWith("gemini-") && "flash" in it.id && !unsuitable.containsMatchIn(it.id) }
            .sortedWith(compareBy<Model>({ "lite" in it.id }, { -version(it.id) }, { preview.containsMatchIn(it.id) }, { it.id.length }, { it.id }))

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
                invalidKey || code == 401 || (code == 403 && status == "PERMISSION_DENIED") -> Failure(Problem.Key, message)
                code == 429 && daily -> Failure(Problem.DailyLimit, message)
                code == 429 -> Failure(Problem.RateLimited, message, retry)
                code >= 500 -> Failure(Problem.Unavailable, message, retry)
                else -> Failure(Problem.Other, message, code = code)
            }
        }
    }
}
