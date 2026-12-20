/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NavigationDiagnosticsTest {
    // Made-up values, shaped like the real ones.
    private val sessionId = "A1B2C3D4E5F60718293A4B5C6D7E8F90"
    private val samlResponse = "PHNhbWxwOlJlc3BvbnNlIHhtbG5zOnNhbWxwPSJ1cm46b2FzaXM6bmFtZXM6dGM6U0FNTDoyLjA6cHJvdG9jb2wiPg=="

    @Test
    fun keepsTheShapeOfTheSamlContinuationButNotItsSession() {
        val described = NavigationDiagnostics.describeUrl(
            "https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO;jsessionid=$sessionId?execution=e1s1&_eventId_proceed")
        assertEquals("https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO;jsessionid=<redacted>?execution=e1s1&_eventId_proceed", described)
        assertFalse(sessionId in described)
    }

    @Test
    fun keepsParameterNamesButNotTheirValues() {
        assertEquals("https://sp.example.test/acs?SAMLRequest=*&RelayState=*&SigAlg=*",
            NavigationDiagnostics.describeUrl("https://sp.example.test/acs?SAMLRequest=fZJdT8IwFIb%2F&RelayState=ss%3Amem%3A1234&SigAlg=http%3A%2F%2Fwww"))
        assertEquals("be.example.app:/oauth2redirect?code=*&state=*",
            NavigationDiagnostics.describeUrl("be.example.app:/oauth2redirect?code=4%2F0AbCdEf123456&state=xyz987654"))
        assertEquals("https://idp.example.test/flow?execution=*&_eventId=proceed",
            NavigationDiagnostics.describeUrl("https://idp.example.test/flow?execution=$sessionId&_eventId=proceed"))
        assertEquals("https://idp.example.test/x?empty=&flag", NavigationDiagnostics.describeUrl("https://idp.example.test/x?empty=&flag"))
    }

    @Test
    fun hidesPathSegmentsThatLookLikeIdentifiers() {
        assertEquals("https://app.example.test/patients/<redacted>/records",
            NavigationDiagnostics.describeUrl("https://app.example.test/patients/85073112345/records"))
        assertEquals("https://app.example.test/reset/<redacted>",
            NavigationDiagnostics.describeUrl("https://app.example.test/reset/3f2a9c1e5b7d4e8f9a0b1c2d3e4f5a6b"))
        assertEquals("https://app.example.test/t/<redacted>",
            NavigationDiagnostics.describeUrl("https://app.example.test/t/QmFzZTY0VG9rZW5WYWx1ZQ"))
        assertEquals("https://app.example.test/<redacted>/x",
            NavigationDiagnostics.describeUrl("https://app.example.test/Jean%20Dupont/x"))
        assertEquals("https://app.example.test/ChooseLoginMethod/itsme",
            NavigationDiagnostics.describeUrl("https://app.example.test/ChooseLoginMethod/itsme"))
        assertEquals("https://app.example.test/s/<redacted>",
            NavigationDiagnostics.describeUrl("https://app.example.test/s/AbCdEfGhIjKlMnOp"))
        for (name in listOf("SAMLResponse", "SAMLRequest", "RelayState", "SigAlg", "_eventId_proceed", "shib_idp_ls_supported"))
            assertTrue(name, NavigationDiagnostics.isPlainName(name, 40))
    }

    @Test
    fun dropsCredentialsFragmentsAndTheContentOfOpaqueAddresses() {
        assertEquals("https://example.test:8443/a#*", NavigationDiagnostics.describeUrl("https://user:secret@example.test:8443/a#token=abc"))
        assertEquals("mailto:<opaque>", NavigationDiagnostics.describeUrl("mailto:someone@example.test"))
        assertEquals("data:<redacted>", NavigationDiagnostics.describeUrl("data:text/html,<form>"))
        assertEquals("javascript:<redacted>", NavigationDiagnostics.describeUrl("javascript:document.forms[0].submit()"))
        assertEquals("about:blank", NavigationDiagnostics.describeUrl("about:blank"))
        assertEquals("none", NavigationDiagnostics.describeUrl(null))
    }

    @Test
    fun namesTheAppThatAnIntentLinkOpens() {
        assertEquals("intent://signin/return?code=*#Intent;scheme=examplesignin;package=be.example.app;S.browser_fallback_url=*",
            NavigationDiagnostics.describeUrl("intent://signin/return?code=1234567#Intent;scheme=examplesignin;package=be.example.app;S.browser_fallback_url=https%3A%2F%2Fexample.test;end"))
        assertEquals("examplesignin://<host>/done", NavigationDiagnostics.describeUrl("examplesignin://AbCdEfGh12345678XyZ/done"))
        assertEquals("be.example.app", NavigationDiagnostics.describePackage("be.example.app"))
        assertEquals("<unusual>", NavigationDiagnostics.describePackage("be.example app"))
        assertEquals("www.ehealth.fgov.be", NavigationDiagnostics.describeHost("https://www.ehealth.fgov.be/idp/x;jsessionid=$sessionId"))
    }

    @Test
    fun theLastPassRemovesAnythingThatSlippedThrough() {
        val line = "1\tengine\t3\tresponse\turl=https://idp.example.test/SSO?SAMLResponse=$samlResponse status=200 " +
            "SAMLResponse=$samlResponse jsessionid=$sessionId reason=authentication-return-needs-an-https-initiator"
        val scrubbed = NavigationDiagnostics.scrub(line)
        assertFalse(samlResponse in scrubbed)
        assertFalse(sessionId in scrubbed)
        assertTrue("url=https://idp.example.test/SSO?SAMLResponse=*" in scrubbed)
        assertTrue("reason=authentication-return-needs-an-https-initiator" in scrubbed)
        assertTrue("status=200" in scrubbed)

        // A described address stays as it was.
        val described = "url=https://www.ehealth.fgov.be/idp/profile/SAML2/POST/SSO;jsessionid=<redacted>?execution=e1s1&_eventId_proceed"
        assertEquals(described, NavigationDiagnostics.scrub(described))
    }

    @Test
    fun recordsOnlyWhileTurnedOnAndMergesBothRecordsInOrder() {
        val cache = Files.createTempDirectory("diagnostics").toFile()
        try {
            NavigationDiagnostics.init(cache)
            NavigationDiagnostics.record("ignored", "not recording yet")
            assertTrue(NavigationDiagnostics.collect().isEmpty())

            NavigationDiagnostics.setEnabled(true)
            assertTrue(File(cache, "${NavigationDiagnostics.DIRECTORY}/${NavigationDiagnostics.FLAG}").exists())
            NavigationDiagnostics.record("android-intent", "action=VIEW\nwith a line break")
            val folder = File(cache, NavigationDiagnostics.DIRECTORY)
            File(folder, NavigationDiagnostics.ENGINE_LOG).writeText("${System.currentTimeMillis() + 60_000}\tengine\t4\tcommit\turl=https://example.test/\n")
            val lines = NavigationDiagnostics.collect()
            assertEquals(3, lines.size)
            assertTrue(lines[0].contains("\tui\t-\tdiagnostics\trecording started"))
            assertTrue(lines[1].contains("android-intent\taction=VIEW with a line break"))
            assertTrue(lines[2].contains("\tengine\t4\tcommit\t"))

            NavigationDiagnostics.setEnabled(false)
            assertFalse(File(folder, NavigationDiagnostics.FLAG).exists())
            NavigationDiagnostics.record("ignored", "stopped")
            assertEquals(4, NavigationDiagnostics.collect().size)

            NavigationDiagnostics.clear()
            assertTrue(NavigationDiagnostics.collect().isEmpty())
        } finally {
            NavigationDiagnostics.setEnabled(false)
            cache.deleteRecursively()
        }
    }
}
