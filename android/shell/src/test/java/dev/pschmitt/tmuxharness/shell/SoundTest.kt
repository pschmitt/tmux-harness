package dev.pschmitt.tmuxharness.shell

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SoundTest {
    @Test
    fun `tells quiet from loud`() {
        fun of(high: Int) = Tape.loudness(ShortArray(Tape.PART) { (if (it % 2 == 0) high else -high).toShort() })
        assertEquals(0f, of(0))
        assertTrue(of(100) < 0.2f)
        assertTrue(of(3000) in 0.6f..0.95f)
        assertEquals(1f, of(20000))
    }
}
