package dev.pschmitt.tmuxharness

import android.app.NotificationManager
import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Bundle
import android.text.format.DateUtils
import android.view.View
import android.widget.Button
import android.widget.ProgressBar
import android.widget.Switch
import android.widget.TextView
import androidx.activity.enableEdgeToEdge
import androidx.core.net.toUri
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding
import rikka.shizuku.Shizuku

/** What is installed, what is newer, and how it gets here. */
@Suppress("UseSwitchCompatOrMaterialCode")
class UpdatesActivity : LockedActivity() {
    private val redraw: () -> Unit = ::draw
    private val came = Shizuku.OnBinderReceivedListener { runOnUiThread(::draw) }
    private val went = Shizuku.OnBinderDeadListener { runOnUiThread(::draw) }
    private val answered = Shizuku.OnRequestPermissionResultListener { _, _ -> runOnUiThread(::draw) }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        setContentView(R.layout.updates)
        ViewCompat.setOnApplyWindowInsetsListener(findViewById(R.id.root)) { root, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            root.updatePadding(bars.left, bars.top, bars.right, bars.bottom)
            WindowInsetsCompat.CONSUMED
        }
        findViewById<TextView>(R.id.installed).text =
            getString(R.string.update_installed, BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE, BuildConfig.COMMIT.take(7))
        findViewById<View>(R.id.look).setOnClickListener { Updates.check(this) }
        findViewById<View>(R.id.update).setOnClickListener { if (Updates.question != null) ask() else Updates.install(this) }
        findViewById<View>(R.id.cancel).setOnClickListener { Updates.cancel(this) }
        findViewById<View>(R.id.shizuku_solve).setOnClickListener { solve() }
        findViewById<Switch>(R.id.by_itself).setOnClickListener {
            settings.updateCheck = (it as Switch).isChecked
            Updates.plan(this)
            draw()
        }
        findViewById<Switch>(R.id.put_by_itself).setOnClickListener {
            settings.updateInstall = (it as Switch).isChecked
            Updates.plan(this)
            draw()
        }
    }

    override fun onResume() {
        super.onResume()
        Updates.watchers += redraw
        Shizuku.addBinderReceivedListenerSticky(came)
        Shizuku.addBinderDeadListener(went)
        Shizuku.addRequestPermissionResultListener(answered)
        // What it told is here
        getSystemService(NotificationManager::class.java).cancel(Updates.WORDS)
        draw()
    }

    override fun onPause() {
        super.onPause()
        Updates.watchers -= redraw
        Shizuku.removeBinderReceivedListener(came)
        Shizuku.removeBinderDeadListener(went)
        Shizuku.removeRequestPermissionResultListener(answered)
    }

    private fun draw() {
        val kept = Updates.Kept(this)
        val found = kept.found
        val now = Updates.now
        val rests = now.step == null
        show(R.id.newest, if (found != null) getString(R.string.update_there, found.code) else getString(if (kept.at == 0L) R.string.update_unknown else R.string.update_none))
        show(R.id.commit, found?.let { getString(R.string.update_commit, it.commit.take(7)) })
        show(R.id.changes_title, found?.let { getString(R.string.update_changes) })
        show(R.id.changes, found?.let { it.changes.joinToString("\n") { line -> "•  $line" }.ifEmpty { getString(R.string.update_silent) } })
        show(R.id.at, kept.at.takeIf { it > 0 }?.let {
            getString(R.string.update_at, DateUtils.getRelativeDateTimeString(this, it, DateUtils.MINUTE_IN_MILLIS, DateUtils.WEEK_IN_MILLIS, 0))
        })
        show(R.id.problem, now.problem)

        findViewById<View>(R.id.progress).visibility = if (rests) View.GONE else View.VISIBLE
        if (now.step != null) {
            val percent = Updates.percent(now)
            findViewById<TextView>(R.id.step).setText(now.step.text)
            show(R.id.amount, Updates.amount(this, now))
            findViewById<ProgressBar>(R.id.bar).apply {
                isIndeterminate = percent == null
                progress = percent ?: 0
            }
            // From here on it is Android's, unless that waits for an answer
            findViewById<View>(R.id.cancel).visibility = if (now.step == Updates.Step.INSTALLING && !Updates.asks) View.GONE else View.VISIBLE
        }
        findViewById<View>(R.id.look).visibility = if (rests) View.VISIBLE else View.GONE
        findViewById<Button>(R.id.update).apply {
            visibility = if (rests && found != null || Updates.question != null) View.VISIBLE else View.GONE
            setText(if (Updates.question != null) R.string.update_go_on else R.string.update_do)
        }

        findViewById<Switch>(R.id.by_itself).isChecked = settings.updateCheck
        findViewById<Switch>(R.id.put_by_itself).apply {
            isChecked = settings.updateInstall
            isEnabled = settings.updateCheck
        }
        val shell = Shell.state(this)
        findViewById<TextView>(R.id.shizuku_state).setText(shell.text)
        findViewById<Button>(R.id.shizuku_solve).apply {
            visibility = if (shell.solve == null) View.GONE else View.VISIBLE
            shell.solve?.let(::setText)
        }
        if (Updates.question == null) asked = false else if (!asked) ask()
    }

    private fun show(id: Int, text: String?) = with(findViewById<TextView>(id)) {
        visibility = if (text == null) View.GONE else View.VISIBLE
        this.text = text
    }

    /** Each of Android's questions comes once by itself, and then when it is wanted. */
    private var asked = false

    private fun ask() {
        asked = true
        try {
            startActivity(Updates.question ?: return)
        } catch (_: ActivityNotFoundException) {
            Updates.cancel(this)
        }
    }

    private fun solve() = when (Shell.state(this)) {
        Shell.State.MISSING -> open(Intent(Intent.ACTION_VIEW, "https://shizuku.rikka.app/download/".toUri()))
        Shell.State.STOPPED -> open(packageManager.getLaunchIntentForPackage(Shell.MANAGER))
        Shell.State.FORBIDDEN -> if (!Shell.ask()) open(packageManager.getLaunchIntentForPackage(Shell.MANAGER)) else Unit
        Shell.State.READY -> draw()
    }

    private fun open(what: Intent?) {
        try {
            startActivity(what ?: return)
        } catch (_: ActivityNotFoundException) {
            // There is nothing that could show it
        }
    }
}
