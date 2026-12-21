/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import java.time.LocalDate
import java.time.ZoneId
import java.time.ZonedDateTime
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.serenityos.ladybird.DownloadKinds.Kind

class DownloadKindsTest {
    private val uuid = "0f8fad5b-d9cb-469f-a165-70867728950e"

    @Test
    fun theTypeOfAFileDecidesItsKindBeforeItsName() {
        assertEquals(Kind.Video, DownloadKinds.kindOf("clip", "video/mp4"))
        assertEquals(Kind.Audio, DownloadKinds.kindOf("song.bin", "Audio/MPEG; charset=binary"))
        assertEquals(Kind.Image, DownloadKinds.kindOf("photo.pdf", "image/jpeg"))
        assertEquals(Kind.Page, DownloadKinds.kindOf("index", "text/html; charset=utf-8"))
        assertEquals(Kind.Document, DownloadKinds.kindOf("report", "application/pdf"))
        assertEquals(Kind.Document,
            DownloadKinds.kindOf("sheet", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"))
    }

    @Test
    fun theNameDecidesWhenTheTypeSaysNothing() {
        assertEquals(Kind.Video, DownloadKinds.kindOf("Holiday.MKV", "application/octet-stream"))
        assertEquals(Kind.Audio, DownloadKinds.kindOf("voice.opus", ""))
        assertEquals(Kind.Image, DownloadKinds.kindOf("scan.heic", ""))
        assertEquals(Kind.Page, DownloadKinds.kindOf("saved.mhtml", ""))
        assertEquals(Kind.Document, DownloadKinds.kindOf("notes.docx", ""))
        assertEquals(Kind.Other, DownloadKinds.kindOf("Vedalia-0.4.1.3-arm64-v8a.apk", "application/vnd.android.package-archive"))
        assertEquals(Kind.Other, DownloadKinds.kindOf("Vedalia-debug-arm64-v8a-4f1c2d3", ""))
        assertEquals(Kind.Other, DownloadKinds.kindOf("archive.tar.gz", ""))
    }

    @Test
    fun findsTheDownloadThatATemporaryFileBelongsTo() {
        assertEquals(42L, DownloadKinds.temporaryDownloadId("Vedalia-0.4.1.3-arm64-v8a.apk.42.$uuid.download"))
        assertEquals(7L, DownloadKinds.temporaryDownloadId("README.7.$uuid.download"))
        // A name that was cut short to fit, or that starts with a dot, still has the parts that the Hub adds.
        assertEquals(3L, DownloadKinds.temporaryDownloadId(".hidden.3.$uuid.download"))
    }

    @Test
    fun leavesAloneFilesThatAreNotTemporaryDownloads() {
        assertNull(DownloadKinds.temporaryDownloadId("Vedalia-0.4.1.3-arm64-v8a.apk"))
        assertNull(DownloadKinds.temporaryDownloadId("movie.download"))
        assertNull(DownloadKinds.temporaryDownloadId("a.42.not-a-uuid.download"))
        assertNull(DownloadKinds.temporaryDownloadId("a.4x2.$uuid.download"))
        assertNull(DownloadKinds.temporaryDownloadId("a.42.$uuid.part"))
        assertNull(DownloadKinds.temporaryDownloadId("42.$uuid.download"))
    }

    @Test
    fun theTimeLeftIsRoundedUp() {
        assertEquals(10L, DownloadKinds.secondsLeft(0, 1000, 100))
        assertEquals(1L, DownloadKinds.secondsLeft(999, 1000, 100))
        assertEquals(0L, DownloadKinds.secondsLeft(1000, 1000, 100))
    }

    @Test
    fun noTimeLeftWithoutASizeOrASpeed() {
        assertNull(DownloadKinds.secondsLeft(10, -1, 100))
        assertNull(DownloadKinds.secondsLeft(10, 1000, 0))
        assertNull(DownloadKinds.secondsLeft(10, 1000, -1))
        assertNull(DownloadKinds.secondsLeft(2000, 1000, 100))
    }

    @Test
    fun thePartDoneStaysBetweenNothingAndAll() {
        assertEquals(0.25f, DownloadKinds.fractionDone(250, 1000)!!, 0.0001f)
        assertEquals(1f, DownloadKinds.fractionDone(1500, 1000)!!, 0.0001f)
        assertEquals(0f, DownloadKinds.fractionDone(-5, 1000)!!, 0.0001f)
        assertNull(DownloadKinds.fractionDone(250, -1))
        assertNull(DownloadKinds.fractionDone(250, 0))
    }

    @Test
    fun aDownloadBelongsToTheDayWhereTheUserIs() {
        val bucharest = ZoneId.of("Europe/Bucharest")
        val lateOnSunday = ZonedDateTime.of(2026, 12, 20, 23, 30, 0, 0, bucharest).toInstant().toEpochMilli()
        assertEquals(LocalDate.of(2026, 12, 20), DownloadKinds.dayOf(lateOnSunday, bucharest))
        // It's already Monday in Tokyo.
        assertEquals(LocalDate.of(2026, 12, 21), DownloadKinds.dayOf(lateOnSunday, ZoneId.of("Asia/Tokyo")))
    }

    @Test
    fun searchesNamesAndAddressesWhateverTheCase() {
        val url = "https://github.com/example/app/actions/runs/1/artifacts/2"
        assertTrue(DownloadKinds.matches("", "Vedalia.apk", url))
        assertTrue(DownloadKinds.matches("  ", "Vedalia.apk", url))
        assertTrue(DownloadKinds.matches("vedalia", "Vedalia.apk", url))
        assertTrue(DownloadKinds.matches(" GITHUB.com ", "Vedalia.apk", url))
        assertFalse(DownloadKinds.matches("gitlab", "Vedalia.apk", url))
    }

    @Test
    fun doesNotSearchTheContentOfDataAddresses() {
        assertFalse(DownloadKinds.matches("base64", "image.png", "data:image/png;base64,iVBORw0KGgo="))
        assertTrue(DownloadKinds.matches("image", "image.png", "data:image/png;base64,iVBORw0KGgo="))
    }
}
