package dev.pschmitt.tmuxharness.shell

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import org.json.JSONException
import org.json.JSONObject

/** One request to the server, from a thread that may wait. Never on to another address. */
fun <T> Server.request(
    path: String,
    json: String? = null,
    cookies: String? = null,
    token: String? = null,
    read: (HttpURLConnection) -> T,
): T {
    val connection = URL(at(path)).openConnection() as HttpURLConnection
    try {
        connection.instanceFollowRedirects = false
        connection.useCaches = false
        connection.connectTimeout = 15_000
        connection.readTimeout = 30_000
        if (cookies != null) connection.setRequestProperty("Cookie", cookies)
        if (token != null) connection.setRequestProperty("Authorization", "Bearer $token")
        if (json != null) {
            connection.requestMethod = "POST"
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/json")
            // The gateway takes changes from its own page only
            connection.setRequestProperty("Origin", origin)
            connection.outputStream.use { it.write(json.toByteArray()) }
        }
        return read(connection)
    } finally {
        connection.disconnect()
    }
}

/** Whether a gateway of tmux-harness answers there. What installs its page is served to everybody. */
fun Server.answers(): Boolean = request("/app.webmanifest") { answer ->
    if (answer.responseCode != 200) return@request false
    val text = answer.inputStream.use { it.upTo(64 * 1024) }.decodeToString()
    try {
        JSONObject(text).optString("name") == "tmux-harness"
    } catch (_: JSONException) {
        false
    }
}

/** All of it, or the first [most] bytes. */
fun InputStream.upTo(most: Int): ByteArray {
    val out = ByteArrayOutputStream()
    val part = ByteArray(64 * 1024)
    while (out.size() < most) {
        val n = read(part, 0, minOf(part.size, most - out.size()))
        if (n < 0) break
        out.write(part, 0, n)
    }
    return out.toByteArray()
}

/** What went wrong, for people. */
fun reason(error: IOException): Int = when (error) {
    is java.net.UnknownHostException -> R.string.shell_unknown_host
    is javax.net.ssl.SSLException -> R.string.shell_untrusted
    else -> R.string.shell_no_answer
}
