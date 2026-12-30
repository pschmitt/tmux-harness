package dev.pschmitt.tmuxharness

import android.Manifest
import android.annotation.SuppressLint
import android.app.NotificationManager
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.net.http.SslError
import android.os.Bundle
import android.os.Parcel
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.browser.auth.AuthTabIntent
import androidx.core.graphics.Insets
import androidx.core.net.toUri
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding
import androidx.webkit.WebViewCompat
import java.io.IOException
import java.lang.ref.WeakReference

/** The page of the server, and what a browser would do around it. */
class MainActivity : LockedActivity() {
    private lateinit var server: Server
    private lateinit var view: HarnessView
    private lateinit var page: Page
    private lateinit var ear: Ear

    /** The sign-in that the browser is busy with. */
    private var signIn: SignIn? = null
    private var shared: Shared? = null
    private var sharedWith: String? = null
    private var place: Links.Place? = null

    /** What the panel over the page is there for; null: it is not there. */
    private var panel: Panel? = null
    private var asked = 0
    private var look: Message.Look? = null
    private val files = FileChooser(this, object : FileChooser.Around {
        override val sheet get() = settings.sheet
        override val look get() = lookOf(this@MainActivity.look)
        override fun late(files: List<Uri>) = read({ Links.talkIn(url) }) { Shared.late(this@MainActivity, files) }
    })

    /** Where the page was when Android ended the app, until there is one again. */
    private var url: String? = null

    private val browser = AuthTabIntent.registerActivityResultLauncher(this) { answer ->
        // Without a tab of this kind the answer comes as an intent, and this says nothing
        if (answer.resultCode == AuthTabIntent.RESULT_OK) signedIn(answer.resultUri?.toString())
    }
    private var language = ""
    private val microphone = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) ear.start(language) else page.tell(Told.heardAll("not-allowed"))
    }

    private val isPrepared get() = ::view.isInitialized

    private enum class Panel { SIGN_IN, PROBLEM }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val server = settings.server
        if (server == null) {
            startActivity(Intent(this, ServerActivity::class.java))
            return finish()
        }
        this.server = server
        current = WeakReference(this)
        Updates.plan(this)
        setContentView(R.layout.main)
        ear = Ear(this, { page.tell(Told.heard(it)) }, { page.tell(Told.heardAll(it)) })
        page = Page(server, ::heard)
        view = findViewById(R.id.page)
        prepare(view)
        makeRoom()
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = back()
        })
        findViewById<Button>(R.id.act).setOnClickListener { if (panel == Panel.SIGN_IN) startSignIn() else retry() }
        findViewById<Button>(R.id.other).setOnClickListener { startActivity(Intent(this, ServerActivity::class.java)) }

        signIn = savedInstanceState?.getString("verifier")?.let(::SignIn)
        url = savedInstanceState?.getString("url")
        savedInstanceState?.let(files::restore)
        val kept = Updates.Kept(this)
        val left = kept.url()?.takeIf(server::owns)
        if (kept.arrived()) {
            val notes = getSystemService(NotificationManager::class.java)
            // Else a notification has said it
            if (kept.shown || !notes.areNotificationsEnabled()) {
                Toast.makeText(this, getString(R.string.update_done, BuildConfig.VERSION_CODE), Toast.LENGTH_LONG).show()
            }
            notes.cancel(Updates.WORDS)
            kept.stay()
        }
        val before = savedInstanceState?.getBundle("page")
        if (before == null || view.restoreState(before) == null) {
            view.loadUrl(savedInstanceState?.getString("url")?.takeIf(server::owns) ?: left ?: server.at("/"))
        }
        if (savedInstanceState == null) take(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (::server.isInitialized) take(intent)
    }

    /** What another app wants: the browser hands over a sign-in, or somebody shares something. */
    private fun take(intent: Intent) {
        if (intent.action == Intent.ACTION_VIEW) {
            place = Links.placeOf(intent.dataString) ?: return signedIn(intent.dataString)
            return handOn()
        }
        if (Shared.isIn(intent)) read({ Launcher.chosen(this, intent) }) { Shared.read(this, intent) }
    }

    /** [to]: the conversation that it is for, if that is known. */
    private fun read(to: () -> String?, what: () -> Shared) {
        worker.execute {
            try {
                val with = to()
                val read = what()
                runOnUiThread {
                    shared = read
                    sharedWith = with
                    handOn()
                }
            } catch (_: Shared.TooLarge) {
                toast(R.string.share_too_large)
            } catch (_: IOException) {
                toast(R.string.share_unreadable)
            } catch (_: SecurityException) {
                toast(R.string.share_unreadable)
            }
        }
    }

    /** Gives the page what was shared, or where to go, once it is there. */
    private fun handOn() {
        if (!page.listens) return
        place?.let { page.tell(Told.open((it as? Links.Talk)?.id)) }
        place = null
        val what = shared?.takeIf { page.listens } ?: return
        shared = null
        val files = if (page.files) what.files else emptyList()
        if (files.size < what.files.size) toast(R.string.old_webview)
        if (files.isEmpty() && what.text.isEmpty()) return
        page.tell(Told.shared(what.text, files, sharedWith))
        files.forEach { page.tell(it.bytes) }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        if (!::view.isInitialized) return
        outState.putString("verifier", signIn?.verifier)
        outState.putString("url", view.url)
        files.save(outState)
        val page = Bundle().also(view::saveState)
        // Android ends an app that wants to keep more than it can take
        if (size(page) < 200_000) outState.putBundle("page", page)
    }

    private fun size(bundle: Bundle): Int {
        val parcel = Parcel.obtain()
        try {
            parcel.writeBundle(bundle)
            return parcel.dataSize()
        } finally {
            parcel.recycle()
        }
    }

    override fun onResume() {
        super.onResume()
        inFront = true
        // It may have changed in the app's settings, or been ended in the page's
        if (::page.isInitialized && page.listens && !switching) page.tell(Told.bell(Alerts.on(this), null))
        if (::view.isInitialized) awake()
        files.refresh()
        if (talks.isNotEmpty()) launch(talks)
    }

    override fun onPause() {
        super.onPause()
        inFront = false
        if (::ear.isInitialized) hush()
        CookieManager.getInstance().flush()
    }

    override fun covered() = files.covered()

    override fun onDestroy() {
        files.covered()
        if (::view.isInitialized) {
            (view.parent as? ViewGroup)?.removeView(view)
            view.destroy()
        }
        super.onDestroy()
    }

    // --- the page

    @SuppressLint("SetJavaScriptEnabled")
    private fun prepare(view: HarnessView) {
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)
        with(view.settings) {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            setGeolocationEnabled(false)
            setSupportZoom(false)
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(view, false)
        view.setBackgroundColor(Color.TRANSPARENT)
        view.onQuote = { page.tell(Told.quote()) }
        view.webViewClient = Client()
        view.webChromeClient = Chrome()
        view.setDownloadListener { url, _, disposition, _, _ -> download(url, disposition) }
        page.listenTo(view)
    }

    private fun heard(message: Message) {
        when (message) {
            Message.Ready -> {
                view.quotable = false
                view.edge = false
                show(null)
                terminal = false
                awake()
                page.tell(Told.app(Ear.works(this), page.files, Alerts.on(this)))
                handOn()
            }

            is Message.Quotable -> view.quotable = message.on
            is Message.Edge -> view.edge = message.on
            is Message.Look -> look(message)
            is Message.Back -> if (asked != 0) {
                asked = 0
                if (!message.taken) backInHistory()
            }

            is Message.Busy -> {
                idle?.invoke(!message.on)
                idle = null
            }

            is Message.Listen -> listen(message.language)
            is Message.Hush -> if (message.drop) ear.drop() else ear.stop()
            is Message.Bell -> notify(message.on) { problem ->
                page.tell(Told.bell(Alerts.on(this), problem?.let(::getString)))
            }

            is Message.Awake -> {
                terminal = message.on
                awake()
            }

            Message.Options -> startActivity(Intent(this, OptionsActivity::class.java))
            is Message.Talks -> launch(message.all)
        }
    }

    private var terminal = false
    private var talks = emptyList<Message.Named>()

    /** The conversations that the launcher has from now on. Android writes them to the disk, so not on the main thread. */
    private fun launch(all: List<Message.Named>) {
        talks = all
        worker.execute { if (all.isEmpty()) Launcher.clear(this) else Launcher.show(this, all) }
    }

    private fun awake() {
        view.keepScreenOn = terminal && settings.awake
    }

    private inner class Client : WebViewClient() {
        /** The navigation that failed: its end must not hide that. */
        private var failed = false

        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            val url = request.url.toString()
            if (!request.isForMainFrame) return !server.owns(url)
            // Signed out on purpose: that is for all of the app. A session that only ran out leaves the notifications on
            if (url == server.at("/auth/signed-out")) {
                Alerts.off(this@MainActivity)
                launch(emptyList())
                // Else the session comes back if the app is ended now, before the WebView writes that it is gone
                CookieManager.getInstance().flush()
            }
            when (wayOf(server, url, request.hasGesture())) {
                Way.HERE -> return false
                Way.SIGN_IN -> if (request.hasGesture()) startSignIn() else show(Panel.SIGN_IN)
                Way.OUTSIDE -> open(url)
                Way.NOWHERE -> Unit
            }
            return true
        }

        /** Also from one conversation to the next. */
        override fun doUpdateVisitedHistory(view: WebView, url: String, again: Boolean) {
            lastUrl = url
        }

        override fun onPageStarted(view: WebView, url: String, icon: Bitmap?) {
            failed = false
            page.left()
        }

        override fun onPageFinished(view: WebView, url: String) {
            if (!failed && panel == Panel.PROBLEM) show(null)
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (!request.isForMainFrame) return
            failed = true
            show(Panel.PROBLEM, getString(if (error.errorCode == ERROR_HOST_LOOKUP) R.string.unknown_host else R.string.no_answer))
        }

        /** The page itself is kept in the app and comes even then, but not before it was there once. */
        override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
            if (!request.isForMainFrame || response.statusCode < 500) return
            failed = true
            show(Panel.PROBLEM, getString(R.string.server_error, response.statusCode))
        }

        /** Never past it: this page can run commands. */
        override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
            handler.cancel()
            failed = true
            show(Panel.PROBLEM, getString(R.string.untrusted))
        }

        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            recreate()
            return true
        }
    }

    private inner class Chrome : WebChromeClient() {
        override fun onShowFileChooser(view: WebView, callback: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
            files.choose(callback, params)
            return true
        }

        /** Camera and microphone of the page itself: it uses neither. */
        override fun onPermissionRequest(request: PermissionRequest) = request.deny()
    }

    private fun open(url: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, url.toUri()).addCategory(Intent.CATEGORY_BROWSABLE))
        } catch (_: ActivityNotFoundException) {
            toast(R.string.no_app)
        }
    }

    private fun download(url: String, disposition: String?) {
        worker.execute {
            try {
                val name = Saved.save(contentResolver, server, url, disposition)
                runOnUiThread { Toast.makeText(this, getString(R.string.saved, name), Toast.LENGTH_LONG).show() }
            } catch (_: IOException) {
                toast(R.string.not_saved)
            }
        }
    }

    private fun toast(text: Int) = runOnUiThread { Toast.makeText(this, text, Toast.LENGTH_LONG).show() }

    // --- signing in

    private fun startSignIn() {
        val new = SignIn.new()
        signIn = new
        show(Panel.SIGN_IN)
        try {
            AuthTabIntent.Builder().build().launch(browser, new.start(server).toUri(), SignIn.SCHEME)
        } catch (_: ActivityNotFoundException) {
            toast(R.string.no_browser)
        }
    }

    private fun signedIn(url: String?) {
        val code = SignIn.codeIn(url) ?: return
        // Not one that this app began
        val begun = signIn ?: return
        signIn = null
        show(Panel.SIGN_IN, getString(R.string.signing_in))
        worker.execute {
            try {
                val cookie = begun.redeem(server, code)
                runOnUiThread {
                    CookieManager.getInstance().setCookie(server.origin, cookie) { reload() }
                }
            } catch (_: SignIn.Refused) {
                runOnUiThread { show(Panel.SIGN_IN, getString(R.string.expired)) }
            } catch (e: IOException) {
                runOnUiThread { show(Panel.SIGN_IN, getString(reason(e))) }
            }
        }
    }

    /** Where it was, if it was somewhere: the page keeps its place and what was typed. */
    private fun reload() {
        CookieManager.getInstance().flush()
        val url = view.url
        if (url != null && server.owns(url) && wayOf(server, url, false) == Way.HERE && url.startsWith(server.at("/#"))) view.reload()
        else view.loadUrl(server.at("/"))
    }

    private fun retry() {
        val url = view.url
        if (url != null && server.owns(url)) view.reload() else view.loadUrl(server.at("/"))
    }

    // --- over the page

    private fun show(what: Panel?, text: String? = null) {
        panel = what
        findViewById<View>(R.id.panel).visibility = if (what == null) View.GONE else View.VISIBLE
        view.visibility = if (what == null) View.VISIBLE else View.INVISIBLE
        if (what == null) return
        val signsIn = what == Panel.SIGN_IN
        findViewById<TextView>(R.id.title).setText(if (signsIn) R.string.signed_out else R.string.not_there)
        findViewById<TextView>(R.id.text).text = text ?: getString(R.string.sign_in_how)
        findViewById<TextView>(R.id.address).text = server.origin.removePrefix("https://")
        val act = findViewById<Button>(R.id.act)
        act.setText(if (signsIn) R.string.sign_in else R.string.retry)
        act.setCompoundDrawablesRelativeWithIntrinsicBounds(if (signsIn) R.drawable.sign_in else R.drawable.retry, 0, 0, 0)
    }

    private fun look(now: Message.Look) {
        look = now
        findViewById<View>(R.id.root).setBackgroundColor(now.color)
        with(WindowCompat.getInsetsController(window, window.decorView)) {
            isAppearanceLightStatusBars = !now.dark
            isAppearanceLightNavigationBars = !now.dark
        }
    }

    /** The page's colours, and the app's own for what it does not tell: dark or light as the page is, whatever Android is. */
    private fun lookOf(page: Message.Look?): Look {
        val now = Configuration(resources.configuration)
        val dark = page?.dark ?: (now.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES)
        now.uiMode = now.uiMode and Configuration.UI_MODE_NIGHT_MASK.inv() or if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
        val own = createConfigurationContext(now)
        return Look(page?.color ?: own.getColor(R.color.ground), dark, page?.act ?: own.getColor(R.color.act))
    }

    /**
     * The keyboard takes its room from the page. The page goes under the system's bars where the WebView tells it
     * how large they are (`safe-area-inset-*`: from version 144 on); below an older one the bars have the page's colour.
     */
    private fun makeRoom() {
        val version = WebViewCompat.getCurrentWebViewPackage(this)?.versionName?.substringBefore('.')?.toIntOrNull() ?: 0
        val bars = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
        ViewCompat.setOnApplyWindowInsetsListener(findViewById(R.id.root)) { root, insets ->
            val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
            val around = insets.getInsets(bars)
            findViewById<View>(R.id.panel).updatePadding(around.left, around.top, around.right, around.bottom)
            if (version < 144) {
                root.updatePadding(around.left, around.top, around.right, maxOf(around.bottom, keyboard))
                return@setOnApplyWindowInsetsListener WindowInsetsCompat.CONSUMED
            }
            root.updatePadding(bottom = keyboard)
            val left = if (keyboard > 0) Insets.of(around.left, around.top, around.right, 0) else around
            WindowInsetsCompat.Builder(insets)
                .setInsets(WindowInsetsCompat.Type.ime(), Insets.NONE)
                .setInsets(WindowInsetsCompat.Type.systemBars(), left)
                .setInsets(WindowInsetsCompat.Type.displayCutout(), Insets.NONE)
                .build()
        }
    }

    // --- Back

    /** First what is open in the page, then the page's history, then out of the app, which stays as it is. */
    private fun back() {
        if (panel != null || !page.listens) return backInHistory()
        val this_one = ++count
        asked = this_one
        page.tell(Told.back())
        // A page that hangs must not hold it up
        view.postDelayed({
            if (asked != this_one) return@postDelayed
            asked = 0
            backInHistory()
        }, 500)
    }

    private var count = 0

    private fun backInHistory() {
        if (panel == null && view.canGoBack()) view.goBack() else moveTaskToBack(true)
    }

    // --- dictation

    private fun listen(language: String) {
        this.language = language
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) ear.start(language)
        else microphone.launch(Manifest.permission.RECORD_AUDIO)
    }

    // --- updates

    private var idle: ((Boolean) -> Unit)? = null

    private fun idle(answer: (Boolean) -> Unit) {
        when {
            signIn != null || shared != null || place != null || files.busy -> answer(false)
            panel != null -> answer(true)
            // It is still loading, or says nothing
            !page.listens -> answer(false)
            else -> {
                idle = answer
                page.tell(Told.busy())
            }
        }
    }

    companion object {
        private var current: WeakReference<MainActivity>? = null
        private val open get() = current?.get()?.takeIf { it.isPrepared && !it.isDestroyed }

        /** Whether the app could end now without a loss: no draft, no upload, nothing being said, chosen or signed in to. On the main thread. */
        fun idle(answer: (Boolean) -> Unit) = open?.idle(answer) ?: answer(true).let {}

        /** Where the page is, or was last. */
        @Volatile var lastUrl: String? = null
            private set

        /** Somebody looks at the page, which rings by itself then. */
        @Volatile var inFront = false
            private set
    }

    /** Nobody is heard while the app is not in front. */
    private fun hush() = ear.stop()
}
