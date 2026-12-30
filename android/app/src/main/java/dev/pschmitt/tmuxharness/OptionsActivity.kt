package dev.pschmitt.tmuxharness

import android.app.KeyguardManager
import android.appwidget.AppWidgetManager
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Intent
import android.graphics.Rect
import android.os.Bundle
import android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS
import android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS
import android.provider.Settings.EXTRA_APP_PACKAGE
import android.view.View
import android.widget.Switch
import android.widget.TextView
import androidx.activity.enableEdgeToEdge
import androidx.core.net.toUri
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding
import dev.pschmitt.tmuxharness.shell.Media

/** The app's own settings; those of the page are in the page. */
@Suppress("UseSwitchCompatOrMaterialCode")
class OptionsActivity : LockedActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        setContentView(R.layout.options)
        ViewCompat.setOnApplyWindowInsetsListener(findViewById(R.id.root)) { root, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            root.updatePadding(bars.left, bars.top, bars.right, bars.bottom)
            WindowInsetsCompat.CONSUMED
        }
        findViewById<TextView>(R.id.version).text = getString(R.string.version, BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE)
        findViewById<View>(R.id.server).setOnClickListener { startActivity(Intent(this, ServerActivity::class.java)) }
        findViewById<View>(R.id.updates).setOnClickListener { startActivity(Intent(this, UpdatesActivity::class.java)) }
        findViewById<View>(R.id.sounds).setOnClickListener {
            startActivity(Intent(ACTION_APP_NOTIFICATION_SETTINGS).putExtra(EXTRA_APP_PACKAGE, packageName))
        }
        findViewById<View>(R.id.battery).setOnClickListener {
            startActivity(Intent(ACTION_APPLICATION_DETAILS_SETTINGS, "package:$packageName".toUri()))
        }
        findViewById<View>(R.id.widget).setOnClickListener {
            AppWidgetManager.getInstance(this).requestPinAppWidget(ComponentName(this, Widget::class.java), null, null)
        }
        pressed(R.id.notes) { box ->
            val on = box.isChecked
            box.isEnabled = false
            say(null)
            notify(on) { problem ->
                say(problem)
                draw()
            }
        }
        pressed(R.id.answers) { settings.answers = it.isChecked }
        pressed(R.id.live) {
            settings.live = it.isChecked
            if (it.isChecked) Live.channel(this)
            Watch.again()
            if (!it.isChecked) Live.off(this)
            draw()
        }
        findViewById<View>(R.id.live_allow).setOnClickListener {
            try {
                startActivity(Live.page(this))
            } catch (_: ActivityNotFoundException) {
                startActivity(Intent(ACTION_APP_NOTIFICATION_SETTINGS).putExtra(EXTRA_APP_PACKAGE, packageName))
            }
        }
        pressed(R.id.launcher) {
            settings.launcher = it.isChecked
            // They come back when the page is shown again
            if (!it.isChecked) Launcher.clear(this)
        }
        pressed(R.id.awake) { settings.awake = it.isChecked }
        pressed(R.id.sheet) {
            settings.sheet = it.isChecked
            if (!it.isChecked) Media.giveBack(this)
        }
        pressed(R.id.lock) { box ->
            val on = box.isChecked
            val impossible = on && !getSystemService(KeyguardManager::class.java).isDeviceSecure
            with(findViewById<View>(R.id.lock_status)) {
                visibility = if (impossible) View.VISIBLE else View.GONE
                // Below the last switch it may be below the screen, and scrolling takes no heed of Android's own bar there
                post { requestRectangleOnScreen(Rect(0, 0, width, height + this@OptionsActivity.findViewById<View>(R.id.root).paddingBottom)) }
            }
            if (impossible) {
                box.isChecked = false
                return@pressed
            }
            // Off as well as on: whoever has the phone in the hand must not switch it off
            confirm { yes ->
                if (yes) {
                    settings.lock = on
                    if (on) Alerts.hide(this)
                    Watch.again()
                    secret(on)
                    if (on) Launcher.clear(this)
                    Widget.again(this)
                }
                draw()
            }
        }
    }

    override fun onResume() {
        super.onResume()
        draw()
    }

    private fun draw() {
        findViewById<TextView>(R.id.address).text = settings.server?.origin?.removePrefix("https://") ?: getString(R.string.which_server)
        findViewById<View>(R.id.updates).visibility = if (Updates.possible(this)) View.VISIBLE else View.GONE
        val found = Updates.Kept(this).found
        findViewById<TextView>(R.id.updates_now).text = when {
            found != null -> getString(R.string.update_there, found.code)
            settings.updateCheck -> getString(R.string.update_looks)
            else -> getString(R.string.update_asked)
        }
        val on = Alerts.on(this)
        for ((id, checked) in listOf(
            R.id.notes to on,
            R.id.answers to settings.answers,
            R.id.live to settings.live,
            R.id.launcher to settings.launcher,
            R.id.awake to settings.awake,
            R.id.sheet to settings.sheet,
            R.id.lock to settings.lock,
        )) {
            findViewById<Switch>(id).apply {
                isChecked = checked
                isEnabled = when (id) {
                    R.id.answers -> on && !settings.lock
                    R.id.live -> on
                    else -> true
                }
            }
        }
        findViewById<View>(R.id.sounds).visibility = if (on) View.VISIBLE else View.GONE
        // It hears over the same connection
        val pins = on && AppWidgetManager.getInstance(this).isRequestPinAppWidgetSupported
        findViewById<View>(R.id.widget).visibility = if (pins) View.VISIBLE else View.GONE
        findViewById<View>(R.id.live_allow).visibility = if (on && settings.live && Live.allowed(this) == false) View.VISIBLE else View.GONE
        findViewById<View>(R.id.battery).visibility = if (on) View.VISIBLE else View.GONE
    }

    private fun say(text: Int?) = with(findViewById<TextView>(R.id.status)) {
        visibility = if (text == null) View.GONE else View.VISIBLE
        if (text != null) setText(text)
    }

    private fun pressed(id: Int, then: (Switch) -> Unit) = findViewById<Switch>(id).setOnClickListener { then(it as Switch) }
}
