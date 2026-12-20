/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AuthenticationReturnTest {
    private val source = "https://signin.example.test"
    private val callback = "https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO;jsessionid=example?execution=test&_eventId_proceed"
    private val pending = checkNotNull(AuthenticationReturn.forLaunch("be.bmid.itsme", 7, source, 1000))

    @Test
    fun acceptsTheOriginalSiteAndTheSamlReturnInTheSameView() {
        assertTrue(pending.matches(7, "$source/continue", 30_000))
        assertTrue(pending.matches(7, callback, 30_000))
        assertTrue(pending.matches(7, callback.replace(";jsessionid=example", ""), 30_000))
        assertFalse(pending.matches(8, callback, 30_000))
        assertFalse(pending.matches(7, callback, 301_001))
    }

    @Test
    fun rejectsUnrelatedLinksAndOtherApps() {
        assertNull(AuthenticationReturn.forLaunch("other.app", 7, source, 1000))
        assertNull(AuthenticationReturn.forLaunch("be.bmid.itsme", 7, "http://signin.example.test", 1000))
        for (link in listOf(
            "http://signin.example.test/continue", "$source:444/continue", "https://example.test/",
            callback.replace(".be/", ".be.other.test/"), callback.replace(".be/", ".be@other.test/"),
            callback.replace("SSO;", "other;"), callback.replace("_eventId_proceed", "cancel"),
            "invalid url", "javascript:void(0)",
        ))
            assertFalse(pending.matches(7, link, 30_000))
    }
}
