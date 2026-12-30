package dev.pschmitt.tmuxharness

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.IOException
import java.util.zip.Deflater
import java.util.zip.Inflater
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class LineTest {
    private fun input(vararg bytes: Int) = DataInputStream(ByteArrayInputStream(ByteArray(bytes.size) { bytes[it].toByte() }))

    /** The example of RFC 6455. */
    @Test fun knowsAWebSocket() = assertEquals("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", Line.acceptOf("dGhlIHNhbXBsZSBub25jZQ=="))

    @Test fun readsFrames() {
        val hello = Line.frameOf(input(0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f))
        assertEquals("Hello", hello.data.decodeToString())
        assertEquals(1, hello.kind)
        assertEquals(false, Line.frameOf(input(0x01, 0x00)).last)
        assertEquals(300, Line.frameOf(input(0x82, 126, 1, 44, *IntArray(300))).data.size)
        assertThrows("a mask", IOException::class.java) { Line.frameOf(input(0x81, 0x80, 0, 0, 0, 0)) }
        assertThrows("too long", IOException::class.java) { Line.frameOf(input(0x82, 127, 0, 0, 0, 1, 0, 0, 0, 0)) }
        assertThrows("cut off", IOException::class.java) { Line.frameOf(input(0x81, 0x05, 0x48)) }
    }

    @Test fun answersWithAMask() {
        val frame = Line.frameOf(10, "abc".toByteArray())
        assertEquals(0x8a.toByte(), frame[0])
        assertEquals(0x83.toByte(), frame[1])
        assertArrayEquals("abc".toByteArray(), ByteArray(3) { (frame[6 + it].toInt() xor frame[2 + it].toInt()).toByte() })
    }

    @Test fun readsOneDeflateStreamInParts() {
        val deflater = Deflater(Deflater.DEFAULT_COMPRESSION, true)
        val inflater = Inflater(true)
        for (text in listOf("one", "one and two", "x".repeat(100_000), "")) {
            deflater.setInput(text.toByteArray())
            val out = ByteArrayOutputStream()
            val part = ByteArray(4096)
            do {
                val n = deflater.deflate(part, 0, part.size, Deflater.SYNC_FLUSH)
                out.write(part, 0, n)
            } while (n == part.size)
            assertEquals(text, Line.inflated(inflater, out.toByteArray()).decodeToString())
        }
    }
}
