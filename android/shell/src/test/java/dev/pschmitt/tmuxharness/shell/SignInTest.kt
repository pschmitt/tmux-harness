package dev.pschmitt.tmuxharness.shell

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SignInTest {
    @Test fun sendsTheHashOfItsSecretOnly() {
        // The example of RFC 7636
        val signIn = SignIn("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
        assertEquals("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM", signIn.challenge())
        assertEquals(
            "https://agents.example.org/auth/app?challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            signIn.start(Server("https://agents.example.org"), SignIn.Client.TMUX_HARNESS),
        )
        assertEquals(
            "https://agents.example.org/auth/app?challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&app=termuxpp",
            signIn.start(Server("https://agents.example.org"), SignIn.Client.TERMUXPP),
        )
        assertEquals(43, SignIn.new().verifier.length)
        assertNotEquals(SignIn.new().verifier, SignIn.new().verifier)
    }

    @Test fun readsTheCodeAndNothingElse() {
        val at = "dev.pschmitt.tmuxharness:/signed-in"
        assertEquals("eyJh_-.mac", SignIn.codeIn("$at?code=eyJh_-.mac", SignIn.Client.TMUX_HARNESS))
        assertNull(SignIn.codeIn("$at?code=eyJh_-.mac", SignIn.Client.TERMUXPP))
        for (url in listOf(null, "", at, "$at?code=", "$at?code=abc", "$at?code=a.b&x=y", "$at?code=a.b#x", "https://evil.example/?code=a.b", "$at?code=a.${"b".repeat(3000)}")) {
            assertNull("$url", SignIn.codeIn(url, SignIn.Client.TMUX_HARNESS))
        }
    }
}
