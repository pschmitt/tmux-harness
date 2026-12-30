package dev.pschmitt.tmuxharness.shell

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WantsTest {
    private fun wants(vararg accept: String) =
        Wants(accept.toList(), many = true, capture = false) { mapOf("png" to "image/png", "pdf" to "application/pdf")[it] }

    @Test fun takesAnythingWithoutAccept() {
        // A WebView says it both ways
        for (any in listOf(wants(), wants(""), wants("*/*"), wants("image/*", "*/*"))) {
            assertTrue(any.types.isEmpty() && any.images && any.videos && any.takes("application/zip"))
        }
    }

    @Test fun takesOnlyWhatThePageAsksFor() {
        val images = wants("image/*")
        assertTrue(images.images && images.takes("image/heic"))
        assertFalse(images.videos || images.takes("video/mp4") || images.takes("imagery/x"))
        val png = wants(".PNG, .pdf")
        assertEquals(listOf("image/png", "application/pdf"), png.types)
        assertTrue(png.images && png.takes("image/png"))
        assertFalse(png.videos || png.takes("image/jpeg"))
        val pdf = wants("application/pdf")
        assertFalse(pdf.images || pdf.videos)
    }

    @Test fun takesAnythingRatherThanTooLittle() = assertTrue(wants(".png", ".what").types.isEmpty())

    @Test fun showsLengthsAsAClock() {
        assertEquals(listOf("0:01", "0:07", "1:00", "12:05", "1:02:03"), listOf(0L, 7_200L, 59_600L, 725_000L, 3_723_000L).map(Media::clock))
    }

    @Test fun canBeReadInEveryTheme() {
        // Ground and accent of the page's themes, and one that nobody has
        for ((ground, act) in listOf(0x1b2029 to 0x93bcff, 0xe6ebf3 to 0x1f62a8, 0x141118 to 0xd8b4fe, 0xfcf8ff to 0x6a3fb5, 0x808080 to 0x777777)) {
            val dark = ground < 0x800000
            val look = Look(ground or Look.BLACK, dark, act or Look.BLACK)
            for (on in listOf(look.sheet, look.knob)) {
                assertTrue("text ${ground.toString(16)}", Look.contrast(look.text, on) >= if (ground == 0x808080) 3.0 else 7.0)
                assertTrue("quiet ${ground.toString(16)}", Look.contrast(look.quiet, on) >= if (ground == 0x808080) 2.0 else 4.5)
            }
            assertTrue("act ${act.toString(16)}", Look.contrast(look.act, look.onAct) >= 4.5)
        }
    }
}
