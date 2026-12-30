package dev.pschmitt.tmuxharness

import android.app.NotificationManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding
import androidx.webkit.WebViewCompat
import dev.pschmitt.tmuxharness.shell.Around
import dev.pschmitt.tmuxharness.shell.HarnessShell
import dev.pschmitt.tmuxharness.shell.Message
import dev.pschmitt.tmuxharness.shell.Shared
import dev.pschmitt.tmuxharness.shell.SignIn
import java.lang.ref.WeakReference

/** The page of the server ([HarnessShell]) as an app of its own. */
class MainActivity : LockedActivity() {
    private var shell: HarnessShell? = null
    private var terminal = false
    private var talks = emptyList<Message.Named>()

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val server = settings.server
        if (server == null) {
            startActivity(Intent(this, ServerActivity::class.java))
            return finish()
        }
        current = WeakReference(this)
        Updates.plan(this)
        setContentView(R.layout.main)
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)
        val shell = HarnessShell(this, findViewById<ViewGroup>(R.id.root), server, Here())
        this.shell = shell
        makeRoom(shell)
        followSplash(shell)
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = shell.back()
        })
        val kept = Updates.Kept(this)
        val left = kept.url()
        if (kept.arrived()) {
            val notes = getSystemService(NotificationManager::class.java)
            // Else a notification has said it
            if (kept.shown || !notes.areNotificationsEnabled()) {
                Toast.makeText(this, getString(R.string.update_done, BuildConfig.VERSION_CODE), Toast.LENGTH_LONG).show()
            }
            notes.cancel(Updates.WORDS)
            kept.stay()
        }
        shell.start(savedInstanceState, left)
        if (savedInstanceState == null) take(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    /** What another app wants: the browser hands over a sign-in, or somebody shares something. */
    private fun take(intent: Intent) {
        val shell = shell ?: return
        if (intent.action == Intent.ACTION_VIEW) {
            val place = Links.placeOf(intent.dataString) ?: return shell.signedIn(intent.dataString)
            return shell.open((place as? Links.Talk)?.id)
        }
        if (Shared.isIn(intent)) shell.share({ Shared.read(this, intent) }) { Launcher.chosen(this, intent) }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        shell?.save(outState)
    }

    override fun onResume() {
        super.onResume()
        inFront = true
        // The settings may have changed in between
        shell?.resume()
        awake()
        if (talks.isNotEmpty()) launch(talks)
    }

    override fun onPause() {
        super.onPause()
        inFront = false
        shell?.pause()
    }

    override fun covered() {
        shell?.covered()
    }

    override fun onDestroy() {
        shell?.destroy()
        super.onDestroy()
    }

    private inner class Here : Around() {
        override val client = SignIn.Client.TMUX_HARNESS
        override val sheet get() = settings.sheet
        override val notes get() = Alerts.on(this@MainActivity)
        override val voice get() = ownRecognizer
        override val other get() = getString(R.string.other)

        override fun other() = startActivity(Intent(this@MainActivity, ServerActivity::class.java))

        override fun at(url: String) {
            lastUrl = url
        }

        override fun look(look: Message.Look) = with(WindowCompat.getInsetsController(window, window.decorView)) {
            isAppearanceLightStatusBars = !look.dark
            isAppearanceLightNavigationBars = !look.dark
        }

        override fun awake(on: Boolean) {
            terminal = on
            this@MainActivity.awake()
        }

        override fun bell(on: Boolean) = notify(on) { problem -> shell?.tellBell(Alerts.on(this@MainActivity), problem?.let(::getString)) }

        override fun options() = startActivity(Intent(this@MainActivity, OptionsActivity::class.java))

        override fun talks(all: List<Message.Named>) = launch(all)

        override fun signedOut() {
            Alerts.off(this@MainActivity)
            launch(emptyList())
        }

        /** Out of the app, which stays as it is. */
        override fun leave() {
            moveTaskToBack(true)
        }

        override fun gone() = recreate()
    }

    /** The conversations that the launcher has from now on. Android writes them to the disk, so not on the main thread. */
    private fun launch(all: List<Message.Named>) {
        talks = all
        worker.execute { if (all.isEmpty()) Launcher.clear(this) else Launcher.show(this, all) }
    }

    private fun awake() {
        findViewById<View>(R.id.root)?.keepScreenOn = terminal && settings.awake
    }

    /** The same logo is under Android's splash screen, so that nothing changes when that goes; from then on it moves. */
    private fun followSplash(shell: HarnessShell) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        splashScreen.setOnExitAnimationListener { splash ->
            // Android shows it without the logo at times, after a notification say
            if (splash.iconView != null) shell.takeOver()
            // Once the logo below is drawn
            splash.postOnAnimation { splash.postOnAnimation(splash::remove) }
        }
    }

    /**
     * The keyboard takes its room from the page. The page goes under the system's bars where the WebView tells it
     * how large they are (`safe-area-inset-*`: from version 144 on); below an older one the bars have the page's colour.
     */
    private fun makeRoom(shell: HarnessShell) {
        val version = WebViewCompat.getCurrentWebViewPackage(this)?.versionName?.substringBefore('.')?.toIntOrNull() ?: 0
        val bars = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
        ViewCompat.setOnApplyWindowInsetsListener(findViewById(R.id.root)) { root, insets ->
            val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
            val around = insets.getInsets(bars)
            shell.pad(around.left, around.top, around.right, around.bottom)
            if (version < 144) {
                shell.room(around.left, around.top, around.right, maxOf(around.bottom, keyboard))
                return@setOnApplyWindowInsetsListener WindowInsetsCompat.CONSUMED
            }
            shell.room(0, 0, 0, keyboard)
            val left = if (keyboard > 0) Insets.of(around.left, around.top, around.right, 0) else around
            WindowInsetsCompat.Builder(insets)
                .setInsets(WindowInsetsCompat.Type.ime(), Insets.NONE)
                .setInsets(WindowInsetsCompat.Type.systemBars(), left)
                .setInsets(WindowInsetsCompat.Type.displayCutout(), Insets.NONE)
                .build()
        }
    }

    companion object {
        private var current: WeakReference<MainActivity>? = null

        /** Whether the app could end now without a loss. On the main thread. */
        fun idle(answer: (Boolean) -> Unit) {
            val shell = current?.get()?.takeIf { !it.isDestroyed }?.shell ?: return answer(true)
            shell.idle(answer)
        }

        /** Where the page is, or was last. */
        @Volatile var lastUrl: String? = null
            private set

        /** Somebody looks at the page, which rings by itself then. */
        @Volatile var inFront = false
            private set
    }
}
