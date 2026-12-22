/**
 * Copyright (c) 2025, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import android.util.Base64
import android.webkit.MimeTypeMap
import android.webkit.URLUtil
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.OutputStream
import java.net.URLDecoder

/**
 * The files that the browser put into the public Downloads folder, newest first. The engine downloads files among the
 * app's own (see [DownloadCenter]), which are copied into the Downloads folder once they're done; data: URLs are decoded
 * and written there at once. Versions before 0.4.2 had the system's DownloadManager download links, whose downloads
 * are still listed with the state that it gives them.
 */
class Downloads(private val context: Context) {
    data class Entry(
        /** DownloadManager id, or -1 for a file written directly. */
        val id: Long,
        val fileName: String,
        val url: String,
        val mimeType: String,
        val started: Long,
        /** For files written directly: their content:// URI. */
        val contentUri: String? = null,
        /** Downloads of incognito tabs are forgotten when the browser closes. Their files stay. */
        val isPrivate: Boolean = false,
        /** The size of the file, or -1 where it isn't known, such as for DownloadManager's downloads. */
        val size: Long = -1,
    )

    enum class State { Pending, Running, Paused, Done, Failed }

    data class Status(val state: State, val bytesSoFar: Long, val totalBytes: Long)

    /** A file that went into the Downloads folder: where it is, and the name and size that it has there. */
    class Saved(val uri: Uri, val fileName: String, val mimeType: String, val size: Long)

    private val manager = context.getSystemService(DownloadManager::class.java)
    private val file = File(context.filesDir, "downloads.json")
    val entries = mutableListOf<Entry>()

    init {
        try {
            if (file.exists()) {
                val array = JSONArray(file.readText())
                for (i in 0 until array.length()) {
                    val o = array.getJSONObject(i)
                    entries.add(Entry(o.getLong("id"), o.getString("fileName"), o.getString("url"), o.optString("mimeType"), o.optLong("started"),
                        o.optString("contentUri").ifEmpty { null }, size = o.optLong("size", -1)))
                }
            }
        } catch (e: Exception) {
            entries.clear()
        }
    }

    /** Writes the image or file of a data: URL into the Downloads folder and lists it, or throws with a message for the user. */
    fun saveDataUrl(url: String, mimeType: String, isPrivate: Boolean): Entry {
        val type = mimeType.ifEmpty { guessMimeType(url) }
        val name = suggestedFileName(url, "", type)
        // data:[<mediatype>][;base64],<data>
        val comma = url.indexOf(',')
        require(comma > 0) { "This data: URL is malformed" }
        val header = url.substring(5, comma)
        val payload = url.substring(comma + 1)
        val bytes = if (header.endsWith(";base64", ignoreCase = true))
            Base64.decode(payload, Base64.DEFAULT)
        else
            URLDecoder.decode(payload.replace("+", "%2B"), "UTF-8").toByteArray()
        val saved = write(name, type) { it.write(bytes) }
        return add(saved, "data:", isPrivate, System.currentTimeMillis())
    }

    /**
     * Copies [source], a file that the engine downloaded, into the Downloads folder and deletes it. Throws with a message
     * for the user, leaving the file where it is, if it can't. Runs on any thread, as it doesn't touch [entries].
     */
    fun copyIntoDownloads(source: File): Saved {
        val name = sanitize(source.name)
        val saved = write(name, mimeTypeForName(name)) { output ->
            source.inputStream().use { it.copyTo(output, COPY_BUFFER_SIZE) }
        }
        source.delete()
        return saved
    }

    /** Makes a file in the Downloads folder, which others see once [fill] filled it. Leaves none behind if that fails. */
    private fun write(name: String, type: String, fill: (OutputStream) -> Unit): Saved {
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, name)
            if (type.isNotEmpty())
                put(MediaStore.Downloads.MIME_TYPE, type)
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val resolver = context.contentResolver
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: error(context.getString(R.string.file_create_failed))
        try {
            resolver.openOutputStream(uri)?.use(fill) ?: error(context.getString(R.string.file_write_failed))
            resolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
        } catch (e: Throwable) {
            runCatching { resolver.delete(uri, null, null) }
            throw e
        }
        // The folder may have had a file of that name, in which case the new one has a number in its name.
        var savedName = name
        var size = -1L
        runCatching {
            resolver.query(uri, arrayOf(MediaStore.Downloads.DISPLAY_NAME, MediaStore.Downloads.SIZE), null, null, null)?.use {
                if (it.moveToFirst()) {
                    it.getString(0)?.let { displayName -> savedName = displayName }
                    if (!it.isNull(1))
                        size = it.getLong(1)
                }
            }
        }
        return Saved(uri, savedName, type, size)
    }

    /** Lists a file that went into the Downloads folder. */
    fun add(saved: Saved, url: String, isPrivate: Boolean, started: Long): Entry {
        val entry = Entry(-1, saved.fileName, url, saved.mimeType, started, saved.uri.toString(), isPrivate, saved.size)
        entries.add(0, entry)
        entries.sortByDescending { it.started }
        save()
        return entry
    }

    /** The state of a download of DownloadManager, or null if it has none anymore, such as when its file was deleted. */
    fun status(entry: Entry): Status? {
        if (entry.id < 0)
            return Status(State.Done, entry.size, entry.size)
        manager.query(DownloadManager.Query().setFilterById(entry.id)).use { cursor ->
            if (!cursor.moveToFirst())
                return null
            val status = cursor.getInt(cursor.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS))
            val soFar = cursor.getLong(cursor.getColumnIndexOrThrow(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR))
            val total = cursor.getLong(cursor.getColumnIndexOrThrow(DownloadManager.COLUMN_TOTAL_SIZE_BYTES))
            val state = when (status) {
                DownloadManager.STATUS_SUCCESSFUL -> State.Done
                DownloadManager.STATUS_FAILED -> State.Failed
                DownloadManager.STATUS_PAUSED -> State.Paused
                DownloadManager.STATUS_RUNNING -> State.Running
                else -> State.Pending
            }
            return Status(state, soFar, total)
        }
    }

    /**
     * What there is now of each of [list]: the state of a download, or null where its file is gone, such as one deleted
     * in the Files app. Runs on any thread, as it asks other apps and can take a while.
     */
    fun inspect(list: List<Entry>): Map<Entry, Status?> = list.associateWith { entry ->
        if (entry.id >= 0)
            return@associateWith runCatching { status(entry) }.getOrElse { Status(State.Done, -1, -1) }
        val uri = entry.contentUri ?: return@associateWith null
        val exists = runCatching {
            context.contentResolver.query(Uri.parse(uri), arrayOf(MediaStore.MediaColumns._ID), null, null, null)?.use { it.moveToFirst() } ?: false
        }.getOrDefault(true)
        if (exists) Status(State.Done, entry.size, entry.size) else null
    }

    /** Where a finished download is, for another app to open. */
    fun uriOf(entry: Entry): Uri? = if (entry.id >= 0) runCatching { manager.getUriForDownloadedFile(entry.id) }.getOrNull() else entry.contentUri?.let(Uri::parse)

    fun mimeTypeOf(entry: Entry): String =
        (if (entry.id >= 0) runCatching { manager.getMimeTypeForDownloadedFile(entry.id) }.getOrNull() else null)
            ?: entry.mimeType.ifEmpty { mimeTypeForName(entry.fileName) }.ifEmpty { "*/*" }

    /** Opens a finished download in an app that can show it. Returns false if none can. */
    fun open(entry: Entry): Boolean {
        val uri = uriOf(entry) ?: return false
        val intent = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, mimeTypeOf(entry))
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        return try {
            context.startActivity(intent)
            true
        } catch (e: ActivityNotFoundException) {
            false
        }
    }

    /** What shares a finished download with another app, or null if it has no file. */
    fun shareIntent(entry: Entry): Intent? {
        val uri = uriOf(entry) ?: return null
        val send = Intent(Intent.ACTION_SEND)
            .setType(mimeTypeOf(entry))
            .putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        return Intent.createChooser(send, entry.fileName)
    }

    /** Removes the entry and deletes its file. */
    fun delete(entry: Entry) {
        deleteFile(entry)
        entries.remove(entry)
        save()
    }

    /** Removes every entry and deletes their files, stopping the downloads that haven't finished. */
    fun deleteAll() {
        entries.forEach { deleteFile(it) }
        entries.clear()
        save()
    }

    private fun deleteFile(entry: Entry) {
        if (entry.id >= 0)
            runCatching { manager.remove(entry.id) }
        else
            entry.contentUri?.let { runCatching { context.contentResolver.delete(Uri.parse(it), null, null) } }
    }

    private fun save() {
        val array = JSONArray()
        entries.filter { !it.isPrivate }.take(MAX_ENTRIES).forEach {
            array.put(JSONObject().put("id", it.id).put("fileName", it.fileName).put("url", it.url).put("mimeType", it.mimeType)
                .put("started", it.started).put("contentUri", it.contentUri ?: "").put("size", it.size))
        }
        val tmp = File(file.parentFile, "${file.name}.tmp")
        tmp.writeText(array.toString())
        tmp.renameTo(file)
    }

    companion object {
        private const val MAX_ENTRIES = 200
        private const val COPY_BUFFER_SIZE = 256 * 1024

        /** Whether opening the file can install an app: the kinds that Android's installer and app stores open. */
        fun installsApp(fileName: String, mimeType: String) =
            mimeType.equals("application/vnd.android.package-archive", ignoreCase = true) ||
                fileName.substringAfterLast('.', "").lowercase() in setOf("apk", "apks", "apkm", "xapk", "aab")

        /** The name that [saveDataUrl] gives the file of a data: URL. */
        fun dataUrlFileName(url: String) = suggestedFileName(url, "", guessMimeType(url))

        fun mimeTypeForName(fileName: String): String {
            val extension = fileName.substringAfterLast('.', "").lowercase()
            if (extension.isEmpty())
                return ""
            return MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: ""
        }

        fun suggestedFileName(url: String, contentDisposition: String, mimeType: String): String {
            // A name the server (or a download attribute) gives is used as-is; guessFileName() would swap its
            // extension for one matching the MIME type (report.txt served as JSON would become report.json).
            fileNameFromDisposition(contentDisposition)?.let { return sanitize(it) }
            if (url.startsWith("data:", ignoreCase = true)) {
                val extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(mimeType)
                return sanitize("download" + (extension?.let { ".$it" } ?: ""))
            }
            return sanitize(URLUtil.guessFileName(url, null, mimeType.ifEmpty { null }))
        }

        private fun fileNameFromDisposition(contentDisposition: String): String? {
            // RFC 6266: filename*=UTF-8''percent-encoded takes precedence over filename="..." or filename=token.
            Regex("filename\\*\\s*=\\s*([^']*)'[^']*'([^;]+)", RegexOption.IGNORE_CASE).find(contentDisposition)?.let {
                val charset = it.groupValues[1].ifEmpty { "UTF-8" }
                return runCatching { URLDecoder.decode(it.groupValues[2].trim().replace("+", "%2B"), charset) }.getOrNull()
            }
            Regex("filename\\s*=\\s*(\"([^\"]*)\"|[^;]+)", RegexOption.IGNORE_CASE).find(contentDisposition)?.let {
                val quoted = it.groupValues[2]
                return (if (it.groupValues[1].startsWith("\"")) quoted else it.groupValues[1]).trim().ifEmpty { null }
            }
            return null
        }

        private fun guessMimeType(url: String): String {
            if (url.startsWith("data:", ignoreCase = true))
                return url.substring(5).substringBefore(',').substringBefore(';').ifEmpty { "text/plain" }
            val extension = MimeTypeMap.getFileExtensionFromUrl(url)
            return MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: ""
        }

        private fun sanitize(name: String) = name.replace(Regex("[\\\\/:*?\"<>|\\x00-\\x1f]"), "_").trim().ifEmpty { "download" }.take(120)
    }
}
