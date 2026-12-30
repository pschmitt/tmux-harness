package dev.pschmitt.tmuxharness

import android.content.Context
import android.webkit.CookieManager
import android.webkit.WebStorage
import androidx.core.content.edit
import dev.pschmitt.tmuxharness.shell.Server
import org.json.JSONException
import org.json.JSONObject

/** All that the app itself keeps, but for its [Token]: the address and what is switched on. The session is a cookie of the WebView. */
class Settings(private val context: Context) {
    private val kept = context.getSharedPreferences("settings", Context.MODE_PRIVATE)

    var server: Server?
        get() = kept.getString("server", null)?.let(Server::parse)
        set(server) {
            if (server == this.server) return
            // Nothing of one server is left for the next
            Alerts.off(context)
            Launcher.clear(context)
            CookieManager.getInstance().removeAllCookies(null)
            WebStorage.getInstance().deleteAllData()
            kept.edit { putString("server", server?.origin) }
        }

    /** Notifications: Allow, Deny and an answer right there. */
    var answers by switch("answers", true)

    /** One notification of the agents at work, and how far they are. */
    var live by switch("live", true)

    /** The latest conversations in the launcher's menu of the app and among the targets for sharing. */
    var launcher by switch("launcher", true)
    var awake by switch("awake", false)

    /** Attaching: the app's own sheet instead of Android's chooser. */
    var sheet by switch("sheet", true)
    var lock by switch("lock", false)

    /** The app looks for updates of itself, and installs them, when nobody asks for it. */
    var updateCheck by switch("update_check", true)
    var updateInstall by switch("update_install", false)

    private fun switch(name: String, usual: Boolean) = object : kotlin.properties.ReadWriteProperty<Settings, Boolean> {
        override fun getValue(thisRef: Settings, property: kotlin.reflect.KProperty<*>) = kept.getBoolean(name, usual)

        override fun setValue(thisRef: Settings, property: kotlin.reflect.KProperty<*>, value: Boolean) = kept.edit { putBoolean(name, value) }
    }
}

/** What the last news said, for when Android ends the app, and for the widget. Only while notifications are on. */
class Known(context: Context) {
    private val kept = context.getSharedPreferences("known", Context.MODE_PRIVATE)

    var marks by words("marks")

    /** The turns whose progress was put away. */
    var away by words("away")

    private fun words(name: String) = object : kotlin.properties.ReadWriteProperty<Known, Map<String, String>?> {
        override fun getValue(thisRef: Known, property: kotlin.reflect.KProperty<*>) = kept.getString(name, null)?.let { text ->
            try {
                val json = JSONObject(text)
                json.keys().asSequence().associateWith(json::getString)
            } catch (_: JSONException) {
                null
            }
        }

        override fun setValue(thisRef: Known, property: kotlin.reflect.KProperty<*>, value: Map<String, String>?) =
            kept.edit { putString(name, value?.let { JSONObject(it).toString() }) }
    }

    fun clear() = kept.edit(commit = true) { clear() }
}
