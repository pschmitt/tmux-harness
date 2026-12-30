package dev.pschmitt.tmuxharness

import android.content.Context
import android.webkit.CookieManager
import android.webkit.WebStorage
import androidx.core.content.edit

/** All that the app itself keeps: the address. The session is a cookie of the WebView. */
class Settings(context: Context) {
    private val kept = context.getSharedPreferences("settings", Context.MODE_PRIVATE)

    var server: Server?
        get() = kept.getString("server", null)?.let(Server::parse)
        set(server) {
            if (server == this.server) return
            // Nothing of one server is left for the next
            CookieManager.getInstance().removeAllCookies(null)
            WebStorage.getInstance().deleteAllData()
            kept.edit { putString("server", server?.origin) }
        }
}
