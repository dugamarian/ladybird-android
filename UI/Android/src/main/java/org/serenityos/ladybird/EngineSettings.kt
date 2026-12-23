/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.os.SystemClock
import org.json.JSONArray
import org.json.JSONObject

/**
 * The engine's settings, which the Hub keeps and saves, as on desktop. Reads what the Hub last said about them, and sends
 * it changes as JSON with the members to change, which it merges into its settings. A change shows here at once, before
 * the Hub has said that it applied it.
 */
class EngineSettings(private val readJson: () -> String, private val sendChanges: (String) -> Unit) {
    private class SentChange(val time: Long, val changes: JSONObject)

    private val recentChanges = mutableListOf<SentChange>()

    /** The settings, with the changes sent lately merged in. */
    val json: JSONObject
        get() {
            val settings = runCatching { JSONObject(readJson()) }.getOrDefault(JSONObject())
            val now = SystemClock.elapsedRealtime()
            recentChanges.removeAll { now - it.time > RECENT_CHANGE_MILLIS }
            for (change in recentChanges)
                merge(settings, change.changes)
            return settings
        }

    /** Sets the member at the dotted path, such as "contentBlockers.enabled", to the value. */
    fun set(dottedPath: String, value: Any) {
        val path = dottedPath.split('.')
        val changes = JSONObject()
        var level = changes
        for (key in path.dropLast(1)) {
            val child = JSONObject()
            level.put(key, child)
            level = child
        }
        level.put(path.last(), value)
        send(changes)
    }

    /** Sets one of the engine's config variables, whose names have dots in them, such as "downloads.maximum_connections_per_download". */
    private fun setConfigVariable(name: String, value: Any) = send(JSONObject().put(CONFIG_VARIABLES, JSONObject().put(name, value)))

    private fun send(changes: JSONObject) {
        recentChanges.add(SentChange(SystemClock.elapsedRealtime(), changes))
        sendChanges(changes.toString())
    }

    private fun section(name: String): JSONObject = json.optJSONObject(name) ?: JSONObject()

    // --- Ad and tracker blocking ---

    data class Subscription(val identifier: String, val url: String, val enabled: Boolean)

    val contentBlockingEnabled get() = section("contentBlockers").optBoolean("enabled", false)

    // The same switch controls the local banner stylesheet and the optional EasyList Cookie subscription.
    val hideCookieBanners get() = builtInLists[COOKIE_LIST] == true

    /** Which of the built-in filter lists are on, by identifier. */
    val builtInLists: Map<String, Boolean>
        get() {
            val lists = section("contentBlockers").optJSONObject("builtInLists") ?: return emptyMap()
            return lists.keys().asSequence().associateWith { lists.optBoolean(it) }
        }

    val subscriptions: List<Subscription>
        get() {
            val array = section("contentBlockers").optJSONArray("customSubscriptions") ?: return emptyList()
            return (0 until array.length()).mapNotNull { index ->
                val entry = array.optJSONObject(index) ?: return@mapNotNull null
                Subscription(entry.optString("identifier"), entry.optString("url"), entry.optBoolean("enabled", true))
            }
        }

    val customFilters: String get() = section("contentBlockers").optString("customFilters", "")

    /** Sites where nothing is blocked. */
    val allowedSites: List<String>
        get() {
            val array = section("contentBlockers").optJSONArray("disabledSites") ?: return emptyList()
            return (0 until array.length()).map { array.optString(it) }.filter { it.isNotEmpty() }
        }

    fun setContentBlockingEnabled(enabled: Boolean) {
        if (enabled) {
            // The filter lists are downloaded and kept up to date only while the browser may update them by itself.
            set("backgroundNetworking.enabled", true)
            set("backgroundNetworking.features.contentBlockerSubscriptionUpdates", true)
            if (builtInLists.none { (id, on) -> on && id != COOKIE_LIST } && subscriptions.none { it.enabled }) {
                set("contentBlockers.builtInLists.easyList", true)
                set("contentBlockers.builtInLists.easyPrivacy", true)
            }
        }
        set("contentBlockers.enabled", enabled)
        if (enabled)
            downloadFilterLists()
    }

    fun setBuiltInList(identifier: String, enabled: Boolean) = set("contentBlockers.builtInLists.$identifier", enabled)

    fun setHideCookieBanners(enabled: Boolean) = setBuiltInList(COOKIE_LIST, enabled)

    fun setSubscriptions(subscriptions: List<Subscription>) {
        val array = JSONArray()
        for (subscription in subscriptions)
            array.put(JSONObject().put("identifier", subscription.identifier).put("url", subscription.url).put("enabled", subscription.enabled))
        set("contentBlockers.customSubscriptions", array)
    }

    /** Turns one of [PRESET_LISTS] on or off, keeping its place among the subscriptions once it has one. */
    fun setPresetList(identifier: String, url: String, enabled: Boolean) {
        val current = subscriptions
        if (current.any { it.identifier == identifier })
            setSubscriptions(current.map { if (it.identifier == identifier) it.copy(url = url, enabled = enabled) else it })
        else if (enabled)
            setSubscriptions(current + Subscription(identifier, url, true))
    }

    fun setCustomFilters(filters: String) = set("contentBlockers.customFilters", filters)

    fun setAllowedSites(sites: List<String>) = set("contentBlockers.disabledSites", JSONArray(sites))

    /**
     * Has the Hub download the lists that are on and that it hasn't downloaded in the last day. The Hub only looks for
     * lists to download when it starts and when the browser starts or stops updating them by itself, so this stops and
     * starts that.
     */
    fun downloadFilterLists() {
        if (!contentBlockingEnabled)
            return
        set("backgroundNetworking.features.contentBlockerSubscriptionUpdates", false)
        set("backgroundNetworking.features.contentBlockerSubscriptionUpdates", true)
    }

    // --- Privacy and security ---

    val globalPrivacyControl get() = json.optBoolean("globalPrivacyControl", false)

    fun setGlobalPrivacyControl(enabled: Boolean) = set("globalPrivacyControl", enabled)

    data class DnsServer(val server: String, val port: Int, val overTls: Boolean, val dnssec: Boolean)

    /** The DNS server to resolve with, or none to use the system's. */
    val dnsServer: DnsServer?
        get() {
            val dns = section("dnsSettings")
            if (dns.optString("mode") != "custom")
                return null
            return DnsServer(dns.optString("server"), dns.optInt("port", 53), dns.optString("type") == "tls", dns.optBoolean("dnssec", false))
        }

    fun setDnsServer(dns: DnsServer?) {
        if (dns == null) {
            set("dnsSettings.mode", "system")
            return
        }
        set("dnsSettings", JSONObject()
            .put("mode", "custom")
            .put("server", dns.server)
            .put("port", dns.port)
            .put("type", if (dns.overTls) "tls" else "udp")
            .put("dnssec", dns.dnssec))
    }

    // --- Tabs ---

    /** After how many minutes in the background a tab is unloaded, or zero for never. */
    val unloadTabsAfterMinutes get() = section("tabs").optInt("discardHiddenTabsAfterMinutes", 120)

    fun setUnloadTabsAfterMinutes(minutes: Int) = set("tabs.discardHiddenTabsAfterMinutes", minutes)

    /** Which tabs share a process: "perTab", "perOrigin" or "perSite". */
    val tabProcesses: String get() = section("tabs").optString("tabProcesses", "perOrigin")

    fun setTabProcesses(value: String) = set("tabs.tabProcesses", value)

    // --- Downloads ---

    /**
     * Over how many connections at once a large file downloads, when its server lets it. Some networks, such as VPNs that
     * route through two servers, stall some of them, and the download pauses; it goes on over one connection.
     */
    val connectionsPerDownload get() = section(CONFIG_VARIABLES).optInt(MAXIMUM_CONNECTIONS_PER_DOWNLOAD, 4)

    fun setConnectionsPerDownload(count: Int) = setConfigVariable(MAXIMUM_CONNECTIONS_PER_DOWNLOAD, count)

    // --- Page zoom ---

    /** How big pages show, text and images alike, on every site the user hasn't zoomed in or out on themselves. */
    val defaultZoom: Double get() = section("content").optDouble("defaultZoomLevelFactor", 1.0)

    fun setDefaultZoom(factor: Double) = set("content.defaultZoomLevelFactor", factor)

    // --- Site settings ---

    /** "allow-audio-and-video", "block-audio" or "block-audio-and-video". */
    val autoplayPolicy: String get() = section("autoplay").optString("policy", "block-audio")

    fun setAutoplayPolicy(policy: String) = set("autoplay.policy", policy)

    companion object {
        private const val RECENT_CHANGE_MILLIS = 5_000L
        private const val COOKIE_LIST = "easyListCookie"

        private const val CONFIG_VARIABLES = "configVariables"
        private const val MAXIMUM_CONNECTIONS_PER_DOWNLOAD = "downloads.maximum_connections_per_download"

        /** The built-in filter lists, as the engine has them: identifier, name, and whether it's for websites of a language. */
        val BUILT_IN_LISTS = listOf(
            Triple("easyList", R.string.filter_easylist, false),
            Triple("easyPrivacy", R.string.filter_easyprivacy, false),
            Triple(COOKIE_LIST, R.string.filter_cookie_banners, false),
            Triple("fanboyAnnoyances", R.string.filter_annoyances, false),
            Triple("fanboySocial", R.string.filter_social, false),
            Triple("adblockWarningRemoval", R.string.filter_adblock_warnings, false),
            Triple("easyListDutch", R.string.filter_lang_dutch, true),
            Triple("easyListGermany", R.string.filter_lang_german, true),
            Triple("listeFR", R.string.filter_lang_french, true),
            Triple("easyListSpanish", R.string.filter_lang_spanish, true),
            Triple("easyListItaly", R.string.filter_lang_italian, true),
            Triple("easyListPortuguese", R.string.filter_lang_portuguese, true),
            Triple("easyListPolish", R.string.filter_lang_polish, true),
            Triple("easyListCzechAndSlovak", R.string.filter_lang_czech_slovak, true),
            Triple("nordicFilters", R.string.filter_lang_nordic, true),
            Triple("ruAdList", R.string.filter_lang_russian_ukrainian, true),
            Triple("bulgarianList", R.string.filter_lang_bulgarian, true),
            Triple("roList", R.string.filter_lang_romanian, true),
            Triple("latvianList", R.string.filter_lang_latvian, true),
            Triple("easyListLithuania", R.string.filter_lang_lithuanian, true),
            Triple("easyListHebrew", R.string.filter_lang_hebrew, true),
            Triple("listeAR", R.string.filter_lang_arabic, true),
            Triple("easyListChina", R.string.filter_lang_chinese, true),
            Triple("koreanList", R.string.filter_lang_korean, true),
            Triple("indianList", R.string.filter_lang_indian, true),
            Triple("abpindo", R.string.filter_lang_indonesian_malay, true),
            Triple("abpvn", R.string.filter_lang_vietnamese, true),
        )

        /**
         * Lists that the engine doesn't have built in, offered next to its own: identifier, name and address. Each is a
         * subscription with an identifier of its own, so that Filter lists shows it as a switch rather than as a list
         * you added. These are AdGuard's builds for uBlock Origin, whose rules suit the engine's blocker best.
         */
        val PRESET_LISTS = listOf(
            Triple("adguardCookieNotices", R.string.filter_adguard_cookie_notices, "https://filters.adtidy.org/extension/ublock/filters/18.txt"),
            Triple("adguardAnnoyances", R.string.filter_adguard_annoyances, "https://filters.adtidy.org/extension/ublock/filters/14.txt"),
        )

        private fun merge(target: JSONObject, changes: JSONObject) {
            for (key in changes.keys()) {
                val value = changes.get(key)
                if (value is JSONObject) {
                    val child = target.optJSONObject(key) ?: JSONObject().also { target.put(key, it) }
                    merge(child, value)
                } else {
                    target.put(key, value)
                }
            }
        }
    }
}
