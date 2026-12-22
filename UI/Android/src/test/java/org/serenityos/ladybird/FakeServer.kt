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
    class Request(val method: String, val path: String, val key: String?, val body: String) {
        /** Whether the client was there for all of the answer. */
        @Volatile var answered = false
    }

    companion object {
        /** In the body of an answer, the server waits here before it sends the rest. */
        fun pause(millis: Int) = "\u0000$millis\u0000"
    }

    private val socket = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    val requests: MutableList<Request> = Collections.synchronizedList(mutableListOf())

    private val acceptor = thread(isDaemon = true) {
        while (!socket.isClosed) {
            val client = runCatching { socket.accept() }.getOrNull() ?: break
            thread(isDaemon = true) { runCatching { client.use(::serve) } }
        }
    }

    private fun serve(client: Socket) {
        val input = client.getInputStream()
        val (method, path) = line(input).split(' ').let { it[0] to it.getOrElse(1) { "/" } }
        val headers = generateSequence { line(input).takeIf { it.isNotEmpty() } }
            .map { it.substringBefore(':').trim().lowercase() to it.substringAfter(':').trim() }
            .toMap()
        val sent = input.readNBytes(headers["content-length"]?.toIntOrNull() ?: 0)
        val request = Request(method, path, headers["x-goog-api-key"], String(sent, Charsets.UTF_8))
        requests.add(request)
        val (status, body) = runCatching { answer(request) }.getOrElse { 500 to it.toString() }
        val parts = body.split('\u0000')
        val length = if (parts.size == 1) "Content-Length: ${body.toByteArray().size}\r\n" else ""
        client.getOutputStream().apply {
            write("HTTP/1.1 $status Fake\r\nContent-Type: application/json\r\n${length}Connection: close\r\n\r\n".toByteArray())
            parts.forEachIndexed { index, part ->
                if (index % 2 == 1) Thread.sleep(part.toLong()) else write(part.toByteArray())
                flush()
            }
        }
        request.answered = true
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

    override fun close() {
        socket.close()
        // It can still take a client until it notices.
        acceptor.join()
    }
}
