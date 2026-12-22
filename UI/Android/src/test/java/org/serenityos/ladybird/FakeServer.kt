/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.Collections
import kotlin.concurrent.thread

/**
 * An HTTP server on the loopback interface that answers as a web API would, and keeps the requests it got. It is made
 * on a plain socket because unit tests compile against android.jar, which lacks the JDK's com.sun.net.httpserver.
 */
internal class FakeServer(private val answer: (Request) -> Pair<Int, String>) : AutoCloseable {
    class Request(val method: String, val path: String, val key: String?, val body: String)

    private val socket = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    val requests: MutableList<Request> = Collections.synchronizedList(mutableListOf())

    init {
        thread(isDaemon = true) {
            while (!socket.isClosed) {
                val client = runCatching { socket.accept() }.getOrNull() ?: break
                thread(isDaemon = true) { client.use(::serve) }
            }
        }
    }

    private fun serve(client: Socket) {
        val input = client.getInputStream()
        val (method, path) = line(input).split(' ').let { it[0] to it.getOrElse(1) { "/" } }
        val headers = generateSequence { line(input).takeIf { it.isNotEmpty() } }
            .map { it.substringBefore(':').trim().lowercase() to it.substringAfter(':').trim() }
            .toMap()
        val length = headers["content-length"]?.toIntOrNull() ?: 0
        val request = Request(method, path, headers["x-goog-api-key"], String(input.readNBytes(length), Charsets.UTF_8))
        requests.add(request)
        val (status, body) = runCatching { answer(request) }.getOrElse { 500 to it.toString() }
        val bytes = body.toByteArray()
        val head = "HTTP/1.1 $status Fake\r\nContent-Type: application/json\r\nContent-Length: ${bytes.size}\r\n" +
            "Connection: close\r\n\r\n"
        client.getOutputStream().apply {
            write(head.toByteArray())
            write(bytes)
            flush()
        }
    }

    private fun line(input: InputStream): String {
        val bytes = ByteArrayOutputStream()
        while (true) {
            val byte = input.read()
            if (byte == -1 || byte == '\n'.code) break
            if (byte != '\r'.code) bytes.write(byte)
        }
        return bytes.toString(Charsets.UTF_8.name())
    }

    val url get() = "http://127.0.0.1:${socket.localPort}/"

    override fun close() = socket.close()
}
