package dev.pschmitt.tmuxharness.shell

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ServerTest {
    private val server = Server("https://agents.example.org")

    @Test fun takesAnAddressAsPeopleTypeIt() {
        for (typed in listOf("agents.example.org", " https://agents.example.org/ ", "HTTPS://Agents.Example.org:443")) {
            assertEquals(typed, server, Server.parse(typed))
        }
        assertEquals("https://10.0.0.1:8443", Server.parse("10.0.0.1:8443")?.origin)
        assertEquals("https://[fd00::1]", Server.parse("[fd00::1]")?.origin)
    }

    @Test fun refusesWhatIsNoServerOrNotSafe() {
        for (typed in listOf("", "http://agents.example.org", "ftp://a.b", "https://me@agents.example.org", "agents.example.org/x", "a b", "https://", "a.b?x", "a.b#x", "javascript:alert(1)")) {
            assertNull(typed, Server.parse(typed))
        }
    }

    @Test fun ownsItsOriginOnly() {
        for (url in listOf("https://agents.example.org", "https://agents.example.org/#/s/a%3Ab", "https://agents.example.org:443/x?y")) {
            assertTrue(url, server.owns(url))
        }
        for (url in listOf(
            null, "", "about:blank", "null", "http://agents.example.org/", "https://agents.example.org.evil.example/", "https://agents.example.org@evil.example/",
            "https://evil.example/https://agents.example.org", "https://agents.example.org:8443/", "https://evil.example\\@agents.example.org/", "blob:https://agents.example.org/x",
        )) {
            assertFalse("$url", server.owns(url))
        }
    }

    @Test fun nothingForeignOpensInTheApp() {
        val at = { url: String -> wayOf(server, url, tapped = true) }
        assertEquals(Way.HERE, at("https://agents.example.org/"))
        assertEquals(Way.HERE, at("https://agents.example.org/#/s/auth/login"))
        assertEquals(Way.HERE, at("https://agents.example.org/auth/signed-out"))
        assertEquals(Way.SIGN_IN, at("https://agents.example.org/auth/login"))
        assertEquals(Way.SIGN_IN, at("https://agents.example.org/auth/login?x"))
        assertEquals(Way.OUTSIDE, at("https://evil.example/auth/login"))
        assertEquals(Way.OUTSIDE, at("http://agents.example.org/"))
        assertEquals(Way.OUTSIDE, at("mailto:a@example.org"))
        for (url in listOf("intent://x#Intent;end", "javascript:alert(1)", "file:///sdcard/x", "content://x/y", "data:text/html,x", "tel:1", "dev.pschmitt.tmuxharness:/signed-in?code=a.b")) {
            assertEquals(url, Way.NOWHERE, at(url))
        }
        assertEquals("a page starts no app by itself", Way.NOWHERE, wayOf(server, "https://evil.example/", tapped = false))
    }
}
