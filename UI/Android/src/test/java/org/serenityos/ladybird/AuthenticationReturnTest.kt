/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AuthenticationReturnTest {
    private val source = "https://signin.example.test"
    private val callback = "https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO;jsessionid=example?execution=test&_eventId_proceed"
    private val pending = checkNotNull(AuthenticationReturn.forLaunch("be.bmid.itsme", 7, source, 1000))

    @Test
    fun aFormTargetIsNotAnExternalReturnIntentWithoutAContinuation() {
        val endpoint = "https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO"
        assertTrue(AuthenticationReturn.isSamlFormNavigation(endpoint))
        assertTrue(AuthenticationReturn.isSamlFormNavigation(callback))
        assertFalse(AuthenticationReturn.isEHealthReturn(endpoint))
        assertFalse(AuthenticationReturn.isSamlFormNavigation(callback.replace("_eventId_proceed", "cancel")))
        assertFalse(AuthenticationReturn.isSamlFormNavigation(endpoint.replace(".be/", ".be.other.test/")))
    }

    @Test
    fun recognizesTheSamlContinuationWithoutAnInMemoryItsmeHandler() {
        assertTrue(AuthenticationReturn.isEHealthSignIn("https://www.ehealth.fgov.be/idp/login"))
        assertTrue(AuthenticationReturn.isEHealthReturn(callback))
        assertTrue(AuthenticationReturn.isEHealthReturn(callback.replace("_eventId_proceed", "_eventId=proceed")))
        assertTrue(AuthenticationReturn.isEHealthReturn(callback.replace(";jsessionid=example", "").replace(".be/", ".be:443/")))
        for (link in listOf(
            callback.replace("https:", "http:"), callback.replace(".be/", ".be@other.test/"),
            callback.replace(".be/", ".be.other.test/"), callback.replace(".be/", ".be:8443/"),
            callback.replace("SSO;", "other;"), callback.replace("=example?", "=example/other?"),
            callback.replace("execution=test&", ""), callback.replace("_eventId_proceed", "_eventId=cancel"),
            "https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO",
        ))
            assertFalse(AuthenticationReturn.isEHealthReturn(link))
    }

    @Test
    fun asksForTheRequestingAppOnADirectReturnInsteadOfOpeningANewTab() {
        val direct = "https://app.helena.example.test/return?code=example%2Bvalue&state=test#complete"
        assertEquals(AuthenticationReturn.Destination.ConfirmApp, pending.destination(7, direct, 30_000) { true })
        assertEquals(AuthenticationReturn.Destination.Unrelated, pending.destination(7, direct, 30_000) { false })
        assertEquals(AuthenticationReturn.Destination.OriginalTab, pending.destination(7, callback, 30_000) { error("eHealth must load first") })
    }

    @Test
    fun onlyAConfirmedReturnInTheOriginalViewCanLaunchTheApp() {
        val actions = mutableListOf<String>()
        val load = { actions.add("load"); Unit }
        pending.answer(7, false, { error("user declined") }, load)
        pending.answer(8, true, { error("wrong tab") }, load)
        pending.answer(7, true, { actions.add("opened") }, load)
        pending.answer(7, true, { false }, load)
        assertEquals(listOf("load", "opened", "load"), actions)
    }

    @Test
    fun aLateIntentCanFollowResumeOnlyOnceAndWithinTheSameShortWindow() {
        val url = "https://app.example.test/return"
        assertTrue(pending.resumeOnce(7, 40_000))
        assertFalse(pending.resumeOnce(7, 44_000))
        assertEquals(AuthenticationReturn.Destination.ConfirmApp, pending.destination(7, url, 44_100) { true })
        assertEquals(AuthenticationReturn.Destination.Unrelated, pending.destination(7, url, 45_001) { true })
    }

    @Test
    fun anAppLinkCannotReplaceTheOriginalViewOrOverrideUrlChecks() {
        val direct = "https://app.example.test/return"
        for (link in listOf("http://app.example.test/", "https://app.example.test:8443/", "https://user@app.example.test/", "intent://return"))
            assertEquals(AuthenticationReturn.Destination.Unrelated, pending.destination(7, link, 40_000) { error("invalid callback") })
        assertEquals(AuthenticationReturn.Destination.Unrelated, pending.destination(8, direct, 40_000) { true })
        assertEquals(AuthenticationReturn.Destination.Unrelated, pending.destination(7, direct, 301_001) { true })
    }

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
