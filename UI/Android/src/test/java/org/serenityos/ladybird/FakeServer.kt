/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.util.Collections

/** An HTTP server on the loopback interface that answers as a web API would, and keeps the requests it got. */
internal class FakeServer(private val answer: (Request) -> Pair<Int, String>) : AutoCloseable {
    class Request(val method: String, val path: String, val key: String?, val body: String)

    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    val requests: MutableList<Request> = Collections.synchronizedList(mutableListOf())

    init {
        server.createContext("/") { exchange ->
            val request = Request(
                exchange.requestMethod,
                exchange.requestURI.toString(),
                exchange.requestHeaders.getFirst("x-goog-api-key"),
                exchange.requestBody.readBytes().toString(Charsets.UTF_8)
            )
            requests.add(request)
            val (status, body) = runCatching { answer(request) }.getOrElse { 500 to it.toString() }
            val bytes = body.toByteArray()
            exchange.sendResponseHeaders(status, if (bytes.isEmpty()) -1 else bytes.size.toLong())
            exchange.responseBody.use { it.write(bytes) }
        }
        server.start()
    }

    val url get() = "http://127.0.0.1:${server.address.port}/"

    override fun close() = server.stop(0)
}
