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
    fun matches(currentViewId: Long, url: String, now: Long): Boolean {
        if (viewId != currentViewId || now - startedAt !in 0L..300_000L)
            return false
        val target = httpsUri(url) ?: return false
        if (target.rawAuthority.equals(authority, ignoreCase = true))
            return true
        // The Belgian identity provider can hand the user back to eHealth on a different origin.
        // The SAML endpoint sometimes includes a path parameter after the endpoint name.
        return target.rawAuthority.equals("www.ehealth.fgov.be", ignoreCase = true) &&
            target.rawPath.substringBefore(';') == "/idp/profile/SAML2/POST/SSO" &&
            target.rawQuery?.split('&')?.any { it.substringBefore('=') == "_eventId_proceed" } == true
    }

    companion object {
        fun forLaunch(packageName: String?, viewId: Long, initiator: String, now: Long): AuthenticationReturn? {
            if (packageName != "be.bmid.itsme")
                return null
            val source = httpsUri(initiator) ?: return null
            return AuthenticationReturn(viewId, source.rawAuthority, now)
        }

        private fun httpsUri(url: String): URI? = runCatching { URI(url) }.getOrNull()?.takeIf {
            it.scheme.equals("https", ignoreCase = true) && it.host != null && it.rawUserInfo == null
        }
    }
}
