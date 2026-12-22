/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

/**
 * What the user has had made of a page: its summaries, and the answers to their questions about it. The tab keeps it for
 * the panel to show again at once.
 */
internal class PageNotes(val page: String) {
    /** In an incognito tab, whether the user has agreed that Google gets the page. */
    var maySend = false

    var summaries: List<PageSummary> = emptyList()
    val questions = mutableListOf<PageQuestion>()

    /** The next question, as far as the user has typed it. */
    var draft = ""
}

/** A summary of a page. Only one of [online] and [device] is there. */
internal class PageSummary(
    val romanian: Boolean,
    val online: OnlineSummary.Result? = null,
    val device: Device? = null,
    val seconds: Int = 0,
) {
    /** What the model on the device wrote, with the passages that it cites and the figures that the article doesn't have. */
    class Device(val text: String, val passages: List<String>, val numbers: List<String>)
}

/** A question about a page, with what there is of its answer. */
internal class PageQuestion(val text: String) {
    var answer: OnlineSummary.Result? = null
    var seconds = 0
    var failure: SummaryRequest.Update.Failed? = null

    /** Whether it's still to be answered. */
    val isOpen get() = failure == null && answer?.finished != true
}
