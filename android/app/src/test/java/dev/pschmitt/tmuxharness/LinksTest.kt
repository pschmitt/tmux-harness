package dev.pschmitt.tmuxharness

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LinksTest {
    @Test fun opensOnlyWhatItKnows() {
        assertEquals(Links.New, Links.placeOf("dev.pschmitt.tmuxharness:/new"))
        for (other in listOf(null, "", "dev.pschmitt.tmuxharness:/", "dev.pschmitt.tmuxharness:/signed-in?code=x", "https://evil.example/new", "x:/new")) {
            assertNull("$other", Links.placeOf(other))
        }
    }
}
