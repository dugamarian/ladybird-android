/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class SummaryModelTest {
    @get:Rule val folder = TemporaryFolder()

    @Test
    fun onlyACompleteVerifiedDownloadBecomesAvailableToTheEngine() {
        val partial = folder.newFile("partial")
        val model = File(folder.root, "model")
        val expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        partial.writeText("abd")
        assertThrows(IllegalStateException::class.java) { verifyAndInstall(partial, model, expected) {} }
        assertFalse(model.exists())
        assertFalse(partial.exists())

        partial.writeText("abc")
        assertThrows(IllegalStateException::class.java) { verifyAndInstall(partial, model, expected) { error("Stop") } }
        assertFalse(model.exists())
        assertEquals("abc", partial.readText())

        verifyAndInstall(partial, model, expected) {}
        assertFalse(partial.exists())
        assertEquals("abc", model.readText())
    }
}
