package dev.pschmitt.tmuxharness.shell

import android.net.Uri
import android.webkit.WebView
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature

/**
 * The line to the page: `window.tmuxHarnessApp`, which only the server's own page has, and of that only the main
 * frame is heard. Strings of a few kinds go over it ([Message], [Told]), no calls.
 */
class Page(private val server: Server, private val heard: (Message) -> Unit) : WebViewCompat.WebMessageListener {
    private var line: JavaScriptReplyProxy? = null

    /** Whether files can go over it. */
    val files = WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_ARRAY_BUFFER)

    val listens get() = line != null

    fun listenTo(view: WebView) {
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
            WebViewCompat.addWebMessageListener(view, "tmuxHarnessApp", setOf(server.origin), this)
        }
    }

    /** Another page is on its way in: this one hears nothing more. */
    fun left() {
        line = null
    }

    override fun onPostMessage(view: WebView, message: WebMessageCompat, from: Uri, main: Boolean, reply: JavaScriptReplyProxy) {
        if (!main || !server.owns(from.toString()) || message.type != WebMessageCompat.TYPE_STRING) return
        val said = Message.parse(message.data) ?: return
        if (said is Message.Ready) line = reply else if (line == null) return
        heard(said)
    }

    fun tell(text: String) {
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) line?.postMessage(text)
    }

    fun tell(bytes: ByteArray) {
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_ARRAY_BUFFER)) line?.postMessage(bytes)
    }
}
