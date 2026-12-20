/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.io.File
import java.util.concurrent.Executors

/**
 * A temporary record of how a sign-in moves between sites, tabs and apps, for a problem that can only be reproduced on
 * a phone. The user turns it on in the settings, reproduces the problem and shares the record.
 *
 * The engine (Libraries/LibWebView/NavigationDiagnostics.cpp) writes engine.log in the same folder, while the file
 * named [FLAG] is there; this writes ui.log with what Android does. Both name hosts, methods, statuses, stages and
 * decisions, never a cookie, a header, a request body, a query or fragment value, a path parameter (such as a session
 * identifier) or a path segment that looks like an identifier: [describeUrl] is the only way an address goes into the
 * record, and [scrub] passes over the whole record once more before it is shared.
 */
internal object NavigationDiagnostics {
    const val DIRECTORY = "navigation-diagnostics"
    const val FLAG = "enabled"
    const val UI_LOG = "ui.log"
    const val ENGINE_LOG = "engine.log"
    const val EXPORT_DIRECTORY = "navigation-diagnostics-export"
    private const val MAX_LOG_BYTES = 2L * 1024 * 1024
    private const val MAX_MESSAGE_LENGTH = 900

    @Volatile private var directory: File? = null
    @Volatile var isEnabled = false
        private set
    private val writer = Executors.newSingleThreadExecutor { Thread(it, "NavigationDiagnostics").apply { isDaemon = true } }

    fun init(cacheDir: File) {
        val folder = File(cacheDir, DIRECTORY)
        directory = folder
        isEnabled = File(folder, FLAG).exists()
    }

    fun setEnabled(enabled: Boolean) {
        val folder = directory ?: return
        if (enabled) {
            folder.mkdirs()
            File(folder, FLAG).createNewFile()
            isEnabled = true
            record("diagnostics", "recording started")
        } else {
            record("diagnostics", "recording stopped")
            isEnabled = false
            File(folder, FLAG).delete()
        }
    }

    /** Appends a line: the time, "ui", the stage and the message. Tabs and line breaks in the message become spaces. */
    fun record(stage: String, message: String) {
        if (!isEnabled)
            return
        val folder = directory ?: return
        val line = "${System.currentTimeMillis()}\tui\t-\t${oneLine(stage, 48)}\t${oneLine(message, MAX_MESSAGE_LENGTH)}\n"
        writer.execute {
            runCatching {
                folder.mkdirs()
                val log = File(folder, UI_LOG)
                if (log.length() > MAX_LOG_BYTES)
                    log.renameTo(File(folder, "$UI_LOG.1"))
                log.appendText(line)
            }
        }
    }

    /** Deletes what was recorded, and leaves recording as it is. */
    fun clear() {
        val folder = directory ?: return
        writer.execute {
            for (name in listOf(UI_LOG, "$UI_LOG.1", ENGINE_LOG, "$ENGINE_LOG.1"))
                File(folder, name).delete()
        }
    }

    /** The lines of both records, in the order they happened, scrubbed once more. Runs on the caller's thread. */
    fun collect(): List<String> {
        val folder = directory ?: return emptyList()
        // Let what was queued before reach the file.
        runCatching { writer.submit {}.get() }
        val lines = mutableListOf<Pair<Long, String>>()
        for (name in listOf("$ENGINE_LOG.1", ENGINE_LOG, "$UI_LOG.1", UI_LOG)) {
            val file = File(folder, name)
            if (!file.exists())
                continue
            runCatching {
                file.forEachLine { line ->
                    val time = line.substringBefore('\t').toLongOrNull() ?: return@forEachLine
                    lines.add(time to line)
                }
            }
        }
        return lines.sortedBy { it.first }.map { (time, line) -> formatTime(time) + "\t" + scrub(line.substringAfter('\t')) }
    }

    fun recordedSize(): Long {
        val folder = directory ?: return 0
        return listOf(UI_LOG, "$UI_LOG.1", ENGINE_LOG, "$ENGINE_LOG.1").sumOf { File(folder, it).length() }
    }

    private fun formatTime(millis: Long): String {
        val calendar = java.util.Calendar.getInstance().apply { timeInMillis = millis }
        return String.format(java.util.Locale.ROOT, "%02d:%02d:%02d.%03d",
            calendar.get(java.util.Calendar.HOUR_OF_DAY), calendar.get(java.util.Calendar.MINUTE),
            calendar.get(java.util.Calendar.SECOND), calendar.get(java.util.Calendar.MILLISECOND))
    }

    private fun oneLine(text: String, maxLength: Int): String {
        val cleaned = buildString(minOf(text.length, maxLength)) {
            for (c in text) {
                if (length >= maxLength)
                    break
                append(if (c == '\t' || c == '\n' || c == '\r' || c.code < 0x20 || c.code == 0x7f) ' ' else c)
            }
        }
        return if (text.length > maxLength) "$cleaned..." else cleaned
    }

    // --- Addresses ---

    private val SCHEME = Regex("^([A-Za-z][A-Za-z0-9+.-]*):")
    private val REDACTED_SCHEMES = setOf("data", "blob", "javascript", "file", "filesystem", "content")

    private fun isUnreserved(c: Char) = c in 'a'..'z' || c in 'A'..'Z' || c in '0'..'9' || c == '-' || c == '.' || c == '_' || c == '~'

    /**
     * A name such as a path segment, a parameter name or an app package: short, plain and not shaped like an identifier,
     * a token or a number. The same rules as is_plain_name() in the engine.
     */
    fun isPlainName(text: String, maxLength: Int): Boolean {
        if (text.isEmpty() || text.length > maxLength)
            return false
        var digits = 0
        var hexDigits = 0
        var caseChanges = 0
        var previousUpper: Boolean? = null
        var hasSeparator = false
        for (c in text) {
            if (!isUnreserved(c))
                return false
            if (c in '0'..'9') digits++
            if (c in '0'..'9' || c in 'a'..'f' || c in 'A'..'F') hexDigits++
            if (c in 'A'..'Z' || c in 'a'..'z') {
                val upper = c in 'A'..'Z'
                if (previousUpper != null && previousUpper != upper)
                    caseChanges++
                previousUpper = upper
            }
            if (c == '-' || c == '.' || c == '_' || c == '~') hasSeparator = true
        }
        if (digits > 3)
            return false
        // Hexadecimal identifiers.
        if (text.length >= 12 && hexDigits == text.length)
            return false
        // Random mixed-case strings, such as base64 tokens, change case far more often than words written in camel
        // case, such as SAMLResponse or ChooseLoginMethod.
        if (text.length >= 12 && caseChanges * 10 > text.length * 4)
            return false
        if (text.length >= 24 && !hasSeparator)
            return false
        return true
    }

    private fun isFlowExecutionKey(value: String) = Regex("e\\d{1,3}s\\d{1,3}").matches(value)

    private fun mayRecordQueryValue(name: String, value: String) = when (name) {
        "execution" -> isFlowExecutionKey(value)
        "_eventId" -> isPlainName(value, 32)
        else -> false
    }

    private fun StringBuilder.appendPathSegment(segment: String) {
        val name = segment.substringBefore(';')
        if (isPlainName(name, 32))
            append(name)
        else if (name.isNotEmpty())
            append("<redacted>")
        if (';' !in segment)
            return
        for (parameter in segment.substringAfter(';').split(';')) {
            append(';')
            val parameterName = parameter.substringBefore('=')
            if (isPlainName(parameterName, 32))
                append(parameterName)
            else if (parameterName.isNotEmpty())
                append("<name>")
            if ('=' in parameter)
                append(if (parameter.substringAfter('=').isNotEmpty()) "=<redacted>" else "=")
        }
    }

    private fun StringBuilder.appendPath(path: String) {
        if (path.isEmpty())
            return
        path.split('/').forEachIndexed { index, segment ->
            if (index == 12) {
                append("/...")
                return
            }
            if (index != 0)
                append('/')
            appendPathSegment(segment)
        }
    }

    private fun StringBuilder.appendQuery(query: String) {
        append('?')
        query.split('&').filter { it.isNotEmpty() }.forEachIndexed { index, parameter ->
            if (index == 16) {
                append("&...")
                return
            }
            if (index != 0)
                append('&')
            val name = parameter.substringBefore('=')
            val plain = isPlainName(name, 40)
            append(if (plain) name else "<name>")
            if ('=' !in parameter)
                return@forEachIndexed
            append('=')
            val value = parameter.substringAfter('=')
            if (value.isEmpty())
                return@forEachIndexed
            append(if (plain && mayRecordQueryValue(name, value)) value else "*")
        }
    }

    private fun StringBuilder.appendIntentDetails(fragment: String) {
        if (!fragment.startsWith("Intent;")) {
            append("#*")
            return
        }
        append("#Intent")
        for (part in fragment.removePrefix("Intent;").split(';')) {
            if (part.isEmpty() || part == "end")
                continue
            val name = part.substringBefore('=')
            append(';')
            if (!isPlainName(name, 40)) {
                append("<name>")
                continue
            }
            append(name)
            if ('=' !in part)
                continue
            append('=')
            val value = part.substringAfter('=')
            val isAppName = name == "package" || name == "scheme" || name == "action" || name == "component"
            if (isAppName && value.length <= 120 && value.all { it.isLetterOrDigit() && it.code < 0x80 || it == '.' || it == '_' || it == '-' || it == '/' })
                append(value)
            else if (value.isNotEmpty())
                append('*')
        }
    }

    /** The address with only what's needed to follow a sign-in: the same rules as describe_url() in the engine. */
    fun describeUrl(url: String?): String {
        if (url == null)
            return "none"
        val schemeMatch = SCHEME.find(url) ?: return if (url.isEmpty()) "empty" else "<not an address>"
        val scheme = schemeMatch.groupValues[1].lowercase()
        if (scheme.length > 64)
            return "<unusual scheme>"
        if (scheme in REDACTED_SCHEMES)
            return "$scheme:<redacted>"
        var rest = url.substring(schemeMatch.range.last + 1)
        if (scheme == "about")
            return "about:" + (rest.takeIf { isPlainName(it, 32) } ?: "<redacted>")

        val hashIndex = rest.indexOf('#')
        val fragment = if (hashIndex >= 0) rest.substring(hashIndex + 1) else null
        if (hashIndex >= 0)
            rest = rest.substring(0, hashIndex)
        val questionIndex = rest.indexOf('?')
        val query = if (questionIndex >= 0) rest.substring(questionIndex + 1) else null
        if (questionIndex >= 0)
            rest = rest.substring(0, questionIndex)

        val builder = StringBuilder(scheme).append(':')
        if (rest.startsWith("//")) {
            val authorityEnd = rest.indexOf('/', 2).takeIf { it >= 0 } ?: rest.length
            val authority = rest.substring(2, authorityEnd).substringAfterLast('@')
            val hostAndPort = authority.lowercase()
            val host = if (hostAndPort.startsWith("[")) hostAndPort.substringBefore(']') + "]" else hostAndPort.substringBefore(':')
            val port = hostAndPort.substring(host.length).removePrefix(":").takeIf { p -> p.isNotEmpty() && p.all { it.isDigit() } }
            builder.append("//")
            if (scheme in setOf("http", "https", "ws", "wss") || isPlainName(host, 64))
                builder.append(host)
            else if (host.isNotEmpty())
                builder.append("<host>")
            if (port != null)
                builder.append(':').append(port)
            builder.appendPath(rest.substring(authorityEnd))
        } else if (rest.startsWith("/")) {
            builder.appendPath(rest)
        } else if (rest.isNotEmpty()) {
            builder.append("<opaque>")
        }
        if (query != null)
            builder.appendQuery(query)
        if (fragment != null) {
            if (scheme == "intent")
                builder.appendIntentDetails(fragment)
            else
                builder.append("#*")
        }
        return builder.toString()
    }

    /** The host of an address, or a name for what it is. */
    fun describeHost(url: String?): String {
        val described = describeUrl(url)
        return described.substringAfter("://", described).substringBefore('/').substringBefore('?').substringBefore('#')
    }

    /** An app's package name, as long as it reads like one. */
    fun describePackage(packageName: String?): String = when {
        packageName.isNullOrEmpty() -> "none"
        packageName.length <= 120 && packageName.all { it.isLetterOrDigit() && it.code < 0x80 || it == '.' || it == '_' } -> packageName
        else -> "<unusual>"
    }

    private val ADDRESS_IN_TEXT = Regex("[A-Za-z][A-Za-z0-9+.-]{1,30}://[^\\s\"'<>()\\]]+")
    private val SENSITIVE_ASSIGNMENT = Regex("(?i)(?<![A-Za-z0-9_-])(jsessionid|sessionid|session|token|access_token|id_token|code|state|samlresponse|samlrequest|relaystate|password|secret|cookie|authorization)=([^\\s;&)?#]+)")
    private val LONG_RUN = Regex("[A-Za-z0-9+/_%=]{32,}")

    // A run of characters such as a token has: long, mixing cases and digits. The record's own words are lowercase and
    // joined by hyphens.
    private fun looksLikeToken(run: String): Boolean {
        val digits = run.count { it.isDigit() }
        return digits >= 4 && run.any { it.isUpperCase() } && run.any { it.isLowerCase() } || run.count { it == '%' } >= 3
    }

    /**
     * Passes over a recorded line once more before it's shared. The record should hold no such thing, so this only
     * guards against a mistake in what writes it: whole addresses are replaced by their description, the value of
     * anything named like a session, a token or a sign-in field, and any long run that looks like a token.
     */
    fun scrub(line: String): String {
        var result = ADDRESS_IN_TEXT.replace(line) { match ->
            val text = match.value
            // A described address is already safe, and describing it again would hide what it kept.
            if ('*' in text || "<redacted>" in text || "<opaque>" in text || "<host>" in text) text else describeUrl(text)
        }
        result = SENSITIVE_ASSIGNMENT.replace(result) { match ->
            val value = match.groupValues[2]
            if (value == "*" || value.startsWith("<redacted>") || isFlowExecutionKey(value)) match.value else "${match.groupValues[1]}=<redacted>"
        }
        result = LONG_RUN.replace(result) { match -> if (looksLikeToken(match.value)) "<redacted>" else match.value }
        return result
    }
}
