/**
 * Copyright (c) 2025, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

data class HistoryEntry(val url: String, var title: String, var lastVisit: Long, var visitCount: Int)
data class Bookmark(val url: String, var title: String, val added: Long)
/** A site the user put on the new tab page. */
data class Favorite(var url: String, var title: String)
data class ClosedTabEntry(val url: String, val title: String, val closed: Long, val tabId: Long)

/** History, bookmarks, settings and the open tabs, kept as small JSON files in the app's private storage. */
class BrowserStore(context: Context) {
    private val dir = context.filesDir
    private val prefs = context.getSharedPreferences("browser", Context.MODE_PRIVATE)

    val history = mutableListOf<HistoryEntry>()
    val bookmarks = mutableListOf<Bookmark>()
    val favorites = mutableListOf<Favorite>()

    /** The tabs the user closed, most recent first, for reopening them later. Incognito tabs never go here. */
    val closedTabs = mutableListOf<ClosedTabEntry>()

    init {
        readArray("history.json")?.let { array ->
            for (i in 0 until array.length()) {
                val o = array.getJSONObject(i)
                history.add(HistoryEntry(o.getString("url"), o.optString("title"), o.optLong("lastVisit"), o.optInt("visitCount", 1)))
            }
        }
        readArray("bookmarks.json")?.let { array ->
            for (i in 0 until array.length()) {
                val o = array.getJSONObject(i)
                bookmarks.add(Bookmark(o.getString("url"), o.optString("title"), o.optLong("added")))
            }
        }
        readArray("favorites.json")?.let { array ->
            for (i in 0 until array.length()) {
                val o = array.getJSONObject(i)
                favorites.add(Favorite(o.getString("url"), o.optString("title")))
            }
        }
        readArray("closed_tabs.json")?.let { array ->
            for (i in 0 until array.length()) {
                val o = array.getJSONObject(i)
                closedTabs.add(ClosedTabEntry(o.getString("url"), o.optString("title"), o.optLong("closed"), o.optLong("tabId", -1)))
            }
        }
    }

    // --- Settings ---

    var searchEngine: String
        get() = prefs.getString("searchEngine", null) ?: "DuckDuckGo"
        set(value) = prefs.edit().putString("searchEngine", value).apply()

    var suggestFavorites: Boolean
        get() = prefs.getBoolean("suggestFavorites", true)
        set(value) = prefs.edit().putBoolean("suggestFavorites", value).apply()

    /** 0 = follow the system, 1 = dark, 2 = light (same values as WebViewImplementation.COLOR_SCHEME_*). */
    var theme: Int
        get() = prefs.getInt("theme", 0)
        set(value) = prefs.edit().putInt("theme", value).apply()

    var keepAddressBarVisible: Boolean
        get() = prefs.getBoolean("keepAddressBarVisible", false)
        set(value) = prefs.edit().putBoolean("keepAddressBarVisible", value).apply()

    var desktopSiteByDefault: Boolean
        get() = prefs.getBoolean("desktopSite", false)
        set(value) = prefs.edit().putBoolean("desktopSite", value).apply()

    /** Rasterize pages on the CPU instead of the GPU. The engine reads it when the app starts. */
    var cpuPainting: Boolean
        get() = prefs.getBoolean(KEY_CPU_PAINTING, false)
        set(value) = prefs.edit().putBoolean(KEY_CPU_PAINTING, value).apply()

    /** Lets pages draw with WebGL. The engine reads it when the app starts. */
    var webgl: Boolean
        get() = prefs.getBoolean("webgl", true)
        set(value) = prefs.edit().putBoolean("webgl", value).apply()

    /** Uses HTTPS where a page or an address asks for HTTP, and asks before going on without it. */
    var httpsFirst: Boolean
        get() = prefs.getBoolean("httpsFirst", true)
        set(value) = prefs.edit().putBoolean("httpsFirst", value).apply()

    // Protections that the engine's processes start with, so that a change takes effect when the app starts anew.

    /** Keeps pages of the internet from devices on the local network. */
    var guardLocalNetwork: Boolean
        get() = prefs.getBoolean("guardLocalNetwork", true)
        set(value) = prefs.edit().putBoolean("guardLocalNetwork", value).apply()

    /** Refuses certificates that aren't publicly logged. */
    var certificateTransparency: Boolean
        get() = prefs.getBoolean("certificateTransparency", true)
        set(value) = prefs.edit().putBoolean("certificateTransparency", value).apply()

    /**
     * Keeps the processes of pages from making new code, which leaves JavaScript and WebAssembly to their interpreters.
     * Off by default, so that pages run their scripts as fast as in other browsers. GrapheneOS's Vanadium turns it on,
     * as the optimizing JITs are where many engine exploits are found. A choice made before stays as it was.
     */
    var forbidNewCode: Boolean
        get() = prefs.getBoolean("forbidNewCode", false)
        set(value) = prefs.edit().putBoolean("forbidNewCode", value).apply()

    /** Keeps the processes of pages, images and the network from the app's files and the rest of the system. */
    var sandbox: Boolean
        get() = prefs.getBoolean("sandbox", true)
        set(value) = prefs.edit().putBoolean("sandbox", value).apply()

    /** Has the phone check the engine's accesses to memory, where it can. */
    var memoryTagging: Boolean
        get() = prefs.getBoolean("memoryTagging", false)
        set(value) = prefs.edit().putBoolean("memoryTagging", value).apply()

    /** Starts without the tabs of the last time. */
    var closeTabsOnExit: Boolean
        get() = prefs.getBoolean("closeTabsOnExit", false)
        set(value) = prefs.edit().putBoolean("closeTabsOnExit", value).apply()

    /** Opens links from other apps in incognito tabs. */
    var openExternalLinksInIncognito: Boolean
        get() = prefs.getBoolean("externalLinksInIncognito", false)
        set(value) = prefs.edit().putBoolean("externalLinksInIncognito", value).apply()

    /**
     * A secret that the app's own home screen shortcuts carry. The activity is open to every app, and any of them could
     * say its link comes from a shortcut, which opens outside of incognito, or as an installed site.
     */
    val shortcutToken: String
        get() = prefs.getString("shortcutToken", null)
            ?: java.util.UUID.randomUUID().toString().also { prefs.edit().putString("shortcutToken", it).commit() }

    /** Whether the app asked to post notifications, for the one that closes the incognito tabs. Asked only once. */
    var askedToNotifyOfIncognitoTabs: Boolean
        get() = prefs.getBoolean("askedToNotifyOfIncognitoTabs", false)
        set(value) = prefs.edit().putBoolean("askedToNotifyOfIncognitoTabs", value).apply()

    /**
     * Whether the app no longer needs to tell that it's called Vedalia now: it told once, to someone who updated from a
     * version before, or it was installed afresh.
     */
    var toldOfRename: Boolean
        get() = prefs.getBoolean("toldOfRename", false)
        set(value) = prefs.edit().putBoolean("toldOfRename", value).apply()

    /** Whether the shortcuts made before they carried [shortcutToken] have it now. */
    var shortcutsHaveToken: Boolean
        get() = prefs.getBoolean("shortcutsHaveToken", false)
        set(value) = prefs.edit().putBoolean("shortcutsHaveToken", value).apply()

    /** Whether Global Privacy Control, which the engine leaves off, was turned on once. Then it's up to the user. */
    var turnedOnGlobalPrivacyControl: Boolean
        get() = prefs.getBoolean("turnedOnGlobalPrivacyControl", false)
        set(value) = prefs.edit().putBoolean("turnedOnGlobalPrivacyControl", value).apply()

    /** Apply the Android default once. The Hub owns the user's choice from then on. */
    var appliedCookieBannerDefault: Boolean
        get() = prefs.getBoolean("appliedCookieBannerDefault", false)
        set(value) = prefs.edit().putBoolean("appliedCookieBannerDefault", value).apply()

    var showFrameRate: Boolean
        get() = prefs.getBoolean("showFrameRate", false)
        set(value) = prefs.edit().putBoolean("showFrameRate", value).apply()

    /** Whether the developer tools outline the compositor's layers on the page, and say what the frames drew again. */
    var showCompositorLayers: Boolean
        get() = prefs.getBoolean("showCompositorLayers", false)
        set(value) = prefs.edit().putBoolean("showCompositorLayers", value).apply()

    /** Whether the settings show the developer tools, which tapping the version five times turns on. */
    var developerTools: Boolean
        get() = prefs.getBoolean("developerTools", false)
        set(value) = prefs.edit().putBoolean("developerTools", value).apply()

    // --- History ---

    fun recordVisit(url: String, title: String) {
        if (!isRecordable(url))
            return
        val now = System.currentTimeMillis()
        val existing = history.find { it.url == url }
        if (existing != null) {
            // Title updates for the page we just recorded shouldn't count as another visit.
            if (now - existing.lastVisit > 2000)
                existing.visitCount++
            existing.lastVisit = now
            if (title.isNotBlank())
                existing.title = title
            history.remove(existing)
            history.add(0, existing)
        } else {
            history.add(0, HistoryEntry(url, title, now, 1))
            if (history.size > MAX_HISTORY)
                history.removeAt(history.lastIndex)
        }
        saveHistory()
    }

    fun removeHistory(entry: HistoryEntry) {
        history.remove(entry)
        saveHistory()
    }

    fun clearHistory() {
        history.clear()
        saveHistory()
        forgetClosedTabs { true }
    }

    /** Forgets the pages last visited at or after [since], in milliseconds since the epoch. */
    fun clearHistorySince(since: Long) {
        history.removeAll { it.lastVisit >= since }
        saveHistory()
        forgetClosedTabs { it.closed >= since }
    }

    // --- Recently closed tabs ---

    fun recordClosedTab(url: String, title: String, tabId: Long) {
        if (!isRecordable(url))
            return
        // A page closed again moves to the top rather than showing twice.
        closedTabs.removeAll { it.url == url }
        closedTabs.add(0, ClosedTabEntry(url, title, System.currentTimeMillis(), tabId))
        while (closedTabs.size > MAX_CLOSED_TABS)
            closedTabs.removeAt(closedTabs.lastIndex)
        saveClosedTabs()
    }

    /** Forgets the tabs that came back, by undoing their closing or reopening them from the list. */
    fun forgetClosedTabs(predicate: (ClosedTabEntry) -> Boolean) {
        if (closedTabs.removeAll(predicate))
            saveClosedTabs()
    }

    private fun saveClosedTabs() {
        val array = JSONArray()
        closedTabs.forEach { array.put(JSONObject().put("url", it.url).put("title", it.title).put("closed", it.closed).put("tabId", it.tabId)) }
        writeArray("closed_tabs.json", array)
    }

    private fun saveHistory() {
        val array = JSONArray()
        history.forEach { array.put(JSONObject().put("url", it.url).put("title", it.title).put("lastVisit", it.lastVisit).put("visitCount", it.visitCount)) }
        writeArray("history.json", array)
    }

    // --- Bookmarks ---

    fun isBookmarked(url: String) = bookmarks.any { it.url == url }

    fun toggleBookmark(url: String, title: String): Boolean {
        val existing = bookmarks.find { it.url == url }
        if (existing != null)
            bookmarks.remove(existing)
        else
            bookmarks.add(0, Bookmark(url, title, System.currentTimeMillis()))
        saveBookmarks()
        return existing == null
    }

    fun removeBookmark(bookmark: Bookmark) {
        bookmarks.remove(bookmark)
        saveBookmarks()
    }

    private fun saveBookmarks() {
        val array = JSONArray()
        bookmarks.forEach { array.put(JSONObject().put("url", it.url).put("title", it.title).put("added", it.added)) }
        writeArray("bookmarks.json", array)
    }

    // --- Favorites, on the new tab page ---

    fun isFavorite(url: String) = favorites.any { it.url == url }

    fun addFavorite(url: String, title: String) {
        if (isFavorite(url))
            return
        favorites.add(Favorite(url, title))
        saveFavorites()
    }

    fun updateFavorite(favorite: Favorite, url: String, title: String) {
        favorite.url = url
        favorite.title = title
        saveFavorites()
    }

    fun removeFavorite(url: String) {
        if (favorites.removeAll { it.url == url })
            saveFavorites()
    }

    private fun saveFavorites() {
        val array = JSONArray()
        favorites.forEach { array.put(JSONObject().put("url", it.url).put("title", it.title)) }
        writeArray("favorites.json", array)
    }

    // --- Suggestions ---

    enum class SuggestionSource { Favorite, Bookmark, History }

    data class Suggestion(val title: String, val url: String, val source: SuggestionSource)

    fun suggestions(query: String, limit: Int, isIncognito: Boolean): List<Suggestion> =
        matchingSuggestions(query, limit, if (!isIncognito && suggestFavorites) favorites else emptyList(), bookmarks, history)

    // --- Open tabs ---

    data class SavedTab(val url: String, val title: String, val webAppId: String? = null, val groupId: Long? = null)

    data class SavedTabGroup(val id: Long, val name: String, val color: Int)

    fun saveTabs(tabs: List<SavedTab>, activeIndex: Int, groups: List<SavedTabGroup>) {
        val array = JSONArray()
        tabs.forEach { tab ->
            array.put(JSONObject().put("url", tab.url).put("title", tab.title).apply {
                tab.webAppId?.let { put("webApp", it) }
                tab.groupId?.let { put("group", it) }
            })
        }
        writeArray("tabs.json", array)
        val groupArray = JSONArray()
        groups.forEach { groupArray.put(JSONObject().put("id", it.id).put("name", it.name).put("color", it.color)) }
        writeArray("tab_groups.json", groupArray)
        prefs.edit().putInt("activeTab", activeIndex).apply()
    }

    fun loadTabs(): Pair<List<SavedTab>, Int> {
        val array = readArray("tabs.json") ?: return Pair(emptyList(), 0)
        val tabs = (0 until array.length()).map {
            array.getJSONObject(it).let { o ->
                SavedTab(o.getString("url"), o.optString("title"), o.optString("webApp").ifEmpty { null }, if (o.has("group")) o.optLong("group") else null)
            }
        }
        return Pair(tabs, prefs.getInt("activeTab", 0))
    }

    fun loadTabGroups(): List<SavedTabGroup> {
        val array = readArray("tab_groups.json") ?: return emptyList()
        return (0 until array.length()).mapNotNull {
            array.optJSONObject(it)?.let { o -> SavedTabGroup(o.getLong("id"), o.optString("name"), o.optInt("color")) }
        }
    }

    private fun readArray(name: String): JSONArray? = try {
        val file = File(dir, name)
        if (file.exists()) JSONArray(file.readText()) else null
    } catch (e: Exception) {
        null
    }

    private fun writeArray(name: String, array: JSONArray) {
        val tmp = File(dir, "$name.tmp")
        tmp.writeText(array.toString())
        tmp.renameTo(File(dir, name))
    }

    companion object {
        private const val MAX_HISTORY = 2000
        private const val MAX_CLOSED_TABS = 25
        private const val KEY_CPU_PAINTING = "cpuPainting"

        /** The theme setting, for before the store exists: [theme]'s value, from the same preferences. */
        fun themeOf(context: Context) = context.getSharedPreferences("browser", Context.MODE_PRIVATE).getInt("theme", 0)

        fun isRecordable(url: String) = url.startsWith("http://") || url.startsWith("https://")

        fun stripScheme(url: String) = url.removePrefix("https://").removePrefix("http://").removePrefix("www.").removeSuffix("/")

        internal fun matchingSuggestions(
            query: String,
            limit: Int,
            favorites: List<Favorite>,
            bookmarks: List<Bookmark>,
            history: List<HistoryEntry>,
        ): List<Suggestion> {
            val q = query.trim().lowercase()
            if (q.isEmpty())
                return emptyList()
            val address = stripScheme(q).ifEmpty { q }
            fun matches(url: String, title: String) = stripScheme(url).lowercase().contains(address) || title.lowercase().contains(q)

            // Keep the first match for each URL, so a favorite keeps its name even after a visit.
            val results = LinkedHashMap<String, Suggestion>()
            for (favorite in favorites) {
                if (matches(favorite.url, favorite.title)) {
                    val title = favorite.title.ifBlank { hostOf(favorite.url) }
                    results.putIfAbsent(favorite.url, Suggestion(title, favorite.url, SuggestionSource.Favorite))
                }
            }
            for (bookmark in bookmarks) {
                if (matches(bookmark.url, bookmark.title))
                    results.putIfAbsent(bookmark.url, Suggestion(bookmark.title, bookmark.url, SuggestionSource.Bookmark))
            }
            history.filter { matches(it.url, it.title) }
                .sortedWith(compareByDescending<HistoryEntry> { stripScheme(it.url).lowercase().startsWith(address) || hostOf(it.url).startsWith(address) }.thenByDescending { it.visitCount })
                .forEach { results.putIfAbsent(it.url, Suggestion(it.title, it.url, SuggestionSource.History)) }
            return results.values.take(limit)
        }

        fun hostOf(url: String): String = try {
            android.net.Uri.parse(url).host?.removePrefix("www.") ?: url
        } catch (e: Exception) {
            url
        }
    }
}
