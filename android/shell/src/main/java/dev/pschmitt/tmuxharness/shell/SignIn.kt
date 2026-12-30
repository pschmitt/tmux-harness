package dev.pschmitt.tmuxharness.shell

import java.io.IOException
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import org.json.JSONObject

/**
 * The browser signs in, as it has the passwords and passkeys, and hands the app a code that is good once and for
 * two minutes, together with the [verifier] only. That one never leaves the app but to the server.
 */
class SignIn(val verifier: String) {
    /** The apps that a gateway hands a code to, each at the [scheme] that is in its manifest. */
    enum class Client(name: String?, val scheme: String) {
        TMUX_HARNESS(null, "dev.pschmitt.tmuxharness"),
        TERMUXPP("termuxpp", "dev.pschmitt.termux");

        internal val asks = name?.let { "&app=$it" }.orEmpty()
    }

    fun start(server: Server, client: Client) = server.at("/auth/app?challenge=${challenge()}${client.asks}")

    fun challenge(): String = encoded(MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray()))

    /** The `Set-Cookie` of the app's own session. */
    fun redeem(server: Server, code: String): String {
        val ask = JSONObject(mapOf("code" to code, "verifier" to verifier)).toString()
        return server.request("/auth/app/session", ask) { answer ->
            when (answer.responseCode) {
                204 -> answer.headerFields.entries
                    .firstOrNull { it.key.equals("set-cookie", ignoreCase = true) }?.value
                    ?.firstOrNull { it.startsWith("__Host-") } ?: throw IOException("no session")

                403 -> throw Refused()
                else -> throw IOException("${answer.responseCode}")
            }
        }
    }

    class Refused : IOException()

    companion object {
        fun new() = SignIn(encoded(ByteArray(32).also(SecureRandom()::nextBytes)))

        /** The code of an answer from the browser. Any app can send one, so it counts only with the verifier. */
        fun codeIn(url: String?, client: Client): String? {
            val code = url?.removePrefix("${client.scheme}:/signed-in?code=") ?: return null
            return code.takeIf { it != url && it.length < 2048 && it.matches(Regex("[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+")) }
        }

        private fun encoded(bytes: ByteArray) = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
    }
}
