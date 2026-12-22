/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.serenityos.ladybird.BrowserStore.Suggestion
import org.serenityos.ladybird.BrowserStore.SuggestionSource

class SuggestionsTest {
    private val url = "https://www.example.test/news"
    private val favorites = listOf(Favorite(url, "Morning paper"), Favorite("https://weather.test/", "Forecast"))
    private val bookmarks = listOf(Bookmark(url, "News", 0), Bookmark("https://example.test/books", "Books", 0))
    private val history = listOf(HistoryEntry(url, "Latest news", 0, 100), HistoryEntry("https://example.test/maps", "Maps", 0, 10))

    @Test
    fun matchesFavoriteNamesAndAddressesIgnoringCase() {
        val expected = listOf(Suggestion("Morning paper", url, SuggestionSource.Favorite))
        for (query in listOf("  MORNING ", "example.test/Ne", "www.example.test/news", url))
            assertEquals(expected, BrowserStore.matchingSuggestions(query, 6, favorites, bookmarks, history))
    }

    @Test
    fun keepsTheFavoriteOnceAheadOfBookmarksAndHistory() {
        val results = BrowserStore.matchingSuggestions("example", 6, favorites, bookmarks, history)
        assertEquals(listOf(
            Suggestion("Morning paper", url, SuggestionSource.Favorite),
            Suggestion("Books", "https://example.test/books", SuggestionSource.Bookmark),
            Suggestion("Maps", "https://example.test/maps", SuggestionSource.History),
        ), results)
    }

    @Test
    fun favoritesShareTheLimitWithOtherSuggestions() {
        val results = BrowserStore.matchingSuggestions("test", 2, favorites, bookmarks, history)
        assertEquals(listOf("Morning paper", "Forecast"), results.map { it.title })
    }

    @Test
    fun withoutFavoritesTheBookmarkStillWinsOverHistory() {
        val results = BrowserStore.matchingSuggestions("example", 6, emptyList(), bookmarks, history)
        assertEquals(listOf("News", "Books", "Maps"), results.map { it.title })
    }

    @Test
    fun noTypedSuggestionsForBlankOrUnmatchedText() {
        for (query in listOf("", "   ", "absent"))
            assertTrue(BrowserStore.matchingSuggestions(query, 6, favorites, bookmarks, history).isEmpty())
    }
}
