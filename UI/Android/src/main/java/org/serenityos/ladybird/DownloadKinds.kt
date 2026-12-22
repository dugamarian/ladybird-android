/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId

/** What the downloads page and the app know of downloaded files from their names alone, without Android. */
object DownloadKinds {
    /** The kinds that the downloads page filters by, in the order of its chips. */
    enum class Kind { Video, Audio, Image, Page, Document, Other }

    private val videoExtensions = setOf("mp4", "m4v", "mkv", "webm", "mov", "avi", "3gp", "3g2", "mpeg", "mpg", "ts", "wmv", "flv")
    private val audioExtensions = setOf("mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "wav", "weba", "mid", "midi", "amr", "wma")
    private val imageExtensions = setOf("jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "heif", "bmp", "svg", "ico", "tif", "tiff", "jxl")
    private val pageExtensions = setOf("html", "htm", "xhtml", "mht", "mhtml")
    private val documentExtensions = setOf(
        "pdf", "txt", "md", "rtf", "csv", "tsv", "epub", "doc", "docx", "odt", "xls", "xlsx", "ods", "ppt", "pptx", "odp", "pages",
        "numbers", "key")

    fun kindOf(fileName: String, mimeType: String): Kind {
        val type = mimeType.lowercase().substringBefore(';').trim()
        when {
            type.startsWith("video/") -> return Kind.Video
            type.startsWith("audio/") -> return Kind.Audio
            type.startsWith("image/") -> return Kind.Image
            type == "text/html" || type == "application/xhtml+xml" || type == "multipart/related" -> return Kind.Page
            type == "application/pdf" || type == "text/plain" || type == "text/csv" || type == "application/epub+zip" ||
                type.startsWith("application/vnd.openxmlformats-officedocument") || type.startsWith("application/vnd.oasis.opendocument") ||
                type == "application/msword" || type == "application/vnd.ms-excel" || type == "application/vnd.ms-powerpoint" -> return Kind.Document
        }
        return when (fileName.substringAfterLast('.', "").lowercase()) {
            in videoExtensions -> Kind.Video
            in audioExtensions -> Kind.Audio
            in imageExtensions -> Kind.Image
            in pageExtensions -> Kind.Page
            in documentExtensions -> Kind.Document
            else -> Kind.Other
        }
    }

    /**
     * The ID of the download that a file holds part of, if it's one of the files that the Hub writes a download to
     * until it's done: "<name>.<ID>.<UUID>.download". See FileDownloader::temporary_destination_for().
     */
    fun temporaryDownloadId(fileName: String): Long? {
        val parts = fileName.split('.').filter { it.isNotEmpty() }
        if (parts.size < 4 || parts.last() != "download")
            return null
        val uuid = parts[parts.size - 2]
        val id = parts[parts.size - 3]
        if (uuid.length != 36 || id.isEmpty() || !id.all { it in '0'..'9' })
            return null
        return id.toLongOrNull()
    }

    /** How many seconds a download has left at its speed, if its size and speed are known. */
    fun secondsLeft(downloadedBytes: Long, totalBytes: Long, bytesPerSecond: Long): Long? {
        if (totalBytes <= 0 || bytesPerSecond <= 0 || downloadedBytes > totalBytes)
            return null
        return (totalBytes - downloadedBytes + bytesPerSecond - 1) / bytesPerSecond
    }

    /** The part done, from 0 to 1, or null while the size isn't known. */
    fun fractionDone(downloadedBytes: Long, totalBytes: Long): Float? {
        if (totalBytes <= 0)
            return null
        return (downloadedBytes.toDouble() / totalBytes).coerceIn(0.0, 1.0).toFloat()
    }

    /** The day of [millis], where the user is, under which the downloads page lists what started then. */
    fun dayOf(millis: Long, zone: ZoneId = ZoneId.systemDefault()): LocalDate = Instant.ofEpochMilli(millis).atZone(zone).toLocalDate()

    /** Whether [query] picks a download out: part of its name or of its address, whatever the case. */
    fun matches(query: String, fileName: String, url: String): Boolean {
        val q = query.trim()
        if (q.isEmpty())
            return true
        return fileName.contains(q, ignoreCase = true) || (!url.startsWith("data:") && url.contains(q, ignoreCase = true))
    }
}
