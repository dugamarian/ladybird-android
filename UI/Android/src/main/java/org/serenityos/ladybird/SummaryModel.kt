/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import java.io.File
import java.io.FileOutputStream
import java.net.URL
import java.security.MessageDigest
import javax.net.ssl.HttpsURLConnection

/** The only networking for summaries. No page, URL, browser cookies or prompt is supplied here. */
internal class SummaryModel(private val context: Context) {
    // Gemma 4 E2B from Google's AI Edge Gallery allowlist (model_allowlists/1_0_25.json).
    private val revision = "6e5c4f1e395deb959c494953478fa5cec4b8008f"
    private val name = "gemma-4-E2B-it.litertlm"
    private val url = URL("https://huggingface.co/litert-community/gemma-4-E2B-it-litert-lm/resolve/$revision/$name")
    private val directory = File(context.noBackupFilesDir, "summary")
    val model = File(directory, "$revision-$name")
    private val partial = File(directory, "${model.name}.part")
    val started get() = partial.exists() || model.exists()

    fun delete() = directory.deleteRecursively()

    class NoSpace : Exception()
    class Metered : Exception()

    private fun Network.connect(target: URL, offset: Long): HttpsURLConnection {
        require(target.protocol == "https")
        return (openConnection(target) as HttpsURLConnection).apply {
            instanceFollowRedirects = false
            connectTimeout = 15000
            readTimeout = 30000
            useCaches = false
            setRequestProperty("Accept-Encoding", "identity")
            if (offset > 0) setRequestProperty("Range", "bytes=$offset-")
        }
    }

    fun install(checkActive: () -> Unit, progress: (Int) -> Unit) {
        if (model.exists()) return
        val manager = context.getSystemService(ConnectivityManager::class.java)
        // Bind both connections to this network so a Wi-Fi disconnect cannot start a 2.6 GB mobile transfer.
        val network = manager.activeNetwork ?: throw Metered()
        fun checkNetwork() {
            if (manager.getNetworkCapabilities(network)?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) != true)
                throw Metered()
        }
        checkNetwork()
        directory.mkdirs()
        // Hugging Face returns the Git LFS object's SHA-256 and length on the pinned revision's
        // redirect, independently of the CDN's ETag (which need not be a digest).
        val metadata = network.connect(url, 0)
        val digest: String
        val size: Long
        val target: URL
        try {
            check(metadata.responseCode in 300..399)
            digest = metadata.getHeaderField("X-Linked-Etag").trim('"')
            check(digest.matches(Regex("[a-fA-F0-9]{64}")))
            size = metadata.getHeaderFieldLong("X-Linked-Size", -1)
            check(size in 2_000_000_000L..3_000_000_000L)
            target = URL(url, metadata.getHeaderField("Location"))
        } finally {
            metadata.disconnect()
        }

        if (partial.length() > size) check(partial.delete())
        var offset = partial.length()
        if (offset < size) {
            checkActive()
            val connection = network.connect(target, offset)
            try {
                when (connection.responseCode) {
                    200 -> offset = 0
                    206 -> check(connection.getHeaderField("Content-Range").startsWith("bytes $offset-"))
                    else -> error("Model unavailable")
                }
                if (directory.usableSpace + partial.length() < size + 256_000_000L) throw NoSpace()
                connection.inputStream.use { input ->
                    FileOutputStream(partial, offset > 0).use { output ->
                        val buffer = ByteArray(128 * 1024)
                        var lastPercent = -1
                        while (offset < size) {
                            checkActive()
                            val percent = (100 * offset / size).toInt()
                            if (percent != lastPercent) {
                                checkNetwork()
                                progress(percent)
                                lastPercent = percent
                            }
                            val count = input.read(buffer)
                            check(count > 0 && offset + count <= size)
                            output.write(buffer, 0, count)
                            offset += count
                        }
                    }
                }
            } finally {
                connection.disconnect()
            }
        }

        progress(100)
        verifyAndInstall(partial, model, digest, checkActive)
    }
}

internal fun verifyAndInstall(partial: File, model: File, digest: String, checkActive: () -> Unit) {
    val hash = MessageDigest.getInstance("SHA-256")
    partial.inputStream().use { input ->
        val buffer = ByteArray(256 * 1024)
        while (true) {
            checkActive()
            val count = input.read(buffer)
            if (count < 0) break
            hash.update(buffer, 0, count)
        }
    }
    if (!hash.digest().joinToString("") { "%02x".format(it) }.equals(digest, ignoreCase = true)) {
        partial.delete()
        error("Model digest mismatch")
    }
    check(partial.renameTo(model))
}
