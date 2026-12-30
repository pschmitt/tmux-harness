package dev.pschmitt.tmuxharness.shell

import org.junit.Assert.assertEquals
import org.junit.Test

class LoadingTest {
    @Test
    fun `a logo that has just come stays until it can be made out`() {
        assertEquals(400, Loading.left(1000, 1000))
        assertEquals(150, Loading.left(1000, 1250))
        assertEquals(0, Loading.left(1000, 9000))
        // There was none, or Android's splash screen had it
        assertEquals(0, Loading.left(0, 1000))
    }
}
