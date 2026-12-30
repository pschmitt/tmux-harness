package dev.pschmitt.tmuxharness.shell

import java.net.URI
import java.net.URISyntaxException

/** The gateway whose page the app shows: an origin, as `https://agents.example.org`. */
data class Server(val origin: String) {
    /** What the page of this server is allowed to do is allowed to no other. */
    fun owns(url: String?): Boolean = url != null && originOf(url) == origin

    fun at(path: String) = origin + path

    companion object {
        /** What somebody typed: with or without the scheme. Only HTTPS, and nothing but a host and a port. */
        fun parse(typed: String): Server? {
            val text = typed.trim()
            val url = if (text.contains("://")) text else "https://$text"
            val uri = uriOf(url) ?: return null
            if (uri.rawUserInfo != null || uri.rawQuery != null || uri.rawFragment != null) return null
            if (uri.rawPath.orEmpty() !in listOf("", "/")) return null
            return originOf(url)?.let(::Server)
        }

        private fun originOf(url: String): String? {
            val uri = uriOf(url) ?: return null
            val host = uri.host?.lowercase() ?: return null
            if (!uri.scheme.equals("https", ignoreCase = true)) return null
            val port = if (uri.port == -1 || uri.port == 443) "" else ":${uri.port}"
            return "https://$host$port"
        }

        /** Strict: what Java reads otherwise than a browser would, with a `\` or a space in it, is no address. */
        private fun uriOf(url: String): URI? = try {
            URI(url).parseServerAuthority()
        } catch (_: URISyntaxException) {
            null
        }
    }
}

enum class Way {
    /** In the app. */
    HERE,

    /** The gateway's sign-in, which the browser does for the app. */
    SIGN_IN,

    /** Another app's: the browser, mail. */
    OUTSIDE,

    NOWHERE,
}

/** Where a navigation of the page goes. Nothing but the server's own pages ever opens in the app. */
fun wayOf(server: Server, url: String, tapped: Boolean): Way {
    if (server.owns(url)) {
        val path = url.removePrefix("https://").substringAfter('/', "").substringBefore('#').substringBefore('?')
        return if (path == "auth/login" || path == "auth/app") Way.SIGN_IN else Way.HERE
    }
    // By itself a page starts no other app
    val scheme = url.substringBefore(':').lowercase()
    return if (tapped && scheme in setOf("https", "http", "mailto")) Way.OUTSIDE else Way.NOWHERE
}
