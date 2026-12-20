/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.net.URI

/** A handoff to itsme belongs to the view that asked for it, including a custom or private tab.
 * Keep only the HTTPS authority, never the sign-in link or its session identifier. */
internal class AuthenticationReturn private constructor(
    private val viewId: Long,
    private val authority: String,
    private val startedAt: Long,
) {
    private var resumedAt: Long? = null

    fun belongsTo(currentViewId: Long, now: Long): Boolean {
        if (viewId != currentViewId || now - startedAt !in 0L..300_000L)
            return false
        return resumedAt?.let { now - it in 0L..DELIVERY_GRACE_MS } ?: true
    }

    // Android may resume the browser before delivering ACTION_VIEW. Allow that intent to arrive,
    // without treating the second resume as another return or extending the deadline.
    fun resumeOnce(currentViewId: Long, now: Long): Boolean {
        if (resumedAt != null || !belongsTo(currentViewId, now))
            return false
        resumedAt = now
        return true
    }

    enum class Destination { OriginalTab, ConfirmApp, Unrelated }

    fun destination(currentViewId: Long, url: String, now: Long, hasAppLink: () -> Boolean): Destination {
        if (!belongsTo(currentViewId, now))
            return Destination.Unrelated
        val target = httpsUri(url) ?: return Destination.Unrelated
        if (isEHealthReturn(target))
            return Destination.OriginalTab
        // The requesting app's HTTPS link may be the incoming intent itself, with no preceding
        // eHealth page and no further redirect. Only ask about an app associated with this URL.
        if ((target.port == -1 || target.port == 443) && hasAppLink())
            return Destination.ConfirmApp
        return if (target.rawAuthority.equals(authority, ignoreCase = true)) Destination.OriginalTab else Destination.Unrelated
    }

    fun matches(currentViewId: Long, url: String, now: Long): Boolean {
        return destination(currentViewId, url, now) { false } == Destination.OriginalTab
    }

    fun answer(currentViewId: Long, accepted: Boolean, launch: () -> Boolean, continueInTab: () -> Unit) {
        if (currentViewId != viewId)
            return
        if (!accepted || !launch())
            continueInTab()
    }

    companion object {
        const val ITSME_PACKAGE = "be.bmid.itsme"
        const val DELIVERY_GRACE_MS = 5_000L

        fun isEHealthSignIn(url: String): Boolean {
            val target = httpsUri(url) ?: return false
            return isEHealth(target) && target.rawPath.startsWith("/idp/")
        }

        private fun isEHealth(target: URI) = target.host.equals("www.ehealth.fgov.be", ignoreCase = true) &&
            (target.port == -1 || target.port == 443)

        // Android can deliver the SAML continuation to a fresh activity, without an in-memory
        // handoff. Recognize only the provider's specific continuation, not a generic SSO page.
        fun isEHealthReturn(url: String): Boolean = httpsUri(url)?.let { isEHealthReturn(it) } == true

        // A form opening a new window can carry its fields in the request body. This applies only
        // to the first navigation of a tab opened during the handoff, never to an arbitrary intent.
        fun isSamlFormNavigation(url: String): Boolean {
            val target = httpsUri(url) ?: return false
            return if (target.rawQuery == null) isSamlEndpoint(target) else isEHealthReturn(target)
        }

        private fun isSamlEndpoint(target: URI) = isEHealth(target) &&
            target.rawPath.substringBefore(';') == "/idp/profile/SAML2/POST/SSO" &&
            '/' !in target.rawPath.substringAfter(';', "")

        private fun isEHealthReturn(target: URI): Boolean {
            if (!isSamlEndpoint(target))
                return false
            val fields = target.rawQuery?.split('&') ?: return false
            return fields.any { it.startsWith("execution=") && it.length > "execution=".length } &&
                fields.any { it.substringBefore('=') == "_eventId_proceed" || it == "_eventId=proceed" }
        }

        fun forLaunch(packageName: String?, viewId: Long, initiator: String, now: Long): AuthenticationReturn? {
            if (packageName != ITSME_PACKAGE)
                return null
            val source = httpsUri(initiator) ?: return null
            return AuthenticationReturn(viewId, source.rawAuthority, now)
        }

        private fun httpsUri(url: String): URI? = runCatching { URI(url) }.getOrNull()?.takeIf {
            it.scheme.equals("https", ignoreCase = true) && it.host != null && it.rawUserInfo == null
        }
    }
}
