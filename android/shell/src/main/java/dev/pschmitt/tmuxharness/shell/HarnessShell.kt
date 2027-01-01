package dev.pschmitt.tmuxharness.shell

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.net.http.SslError
import android.os.Bundle
import android.os.Parcel
import android.view.ContextThemeWrapper
import android.view.LayoutInflater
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
import android.widget.ImageView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultCaller
import androidx.activity.result.ActivityResultCallback
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContract
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.OptIn
import androidx.browser.auth.AuthTabIntent
import androidx.core.net.toUri
import androidx.core.view.updatePadding
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import androidx.webkit.WebViewOutcomeReceiver
import androidx.webkit.WebViewStartUpConfig
import androidx.webkit.WebViewStartUpResult
import androidx.webkit.WebViewStartupException
import java.io.IOException
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.function.Consumer

/**
 * The page of a server in an app's window, and what a browser would do around it: the sign-in, files, dictation,
 * downloads, Back. What the app itself is asked for goes through [Around]. All of it on the main thread.
 *
 * Only [server] is ever shown, and only its page is heard ([Page]).
 */
class HarnessShell(private val activity: ComponentActivity, frame: ViewGroup, private val server: Server, private val around: Around) {
    private val root: View = plainInflater(activity, R.style.shell_theme).inflate(R.layout.shell_page, frame, false)
    private val view: HarnessView = root.findViewById(R.id.shell_view)
    private val cover: View = root.findViewById(R.id.shell_panel)
    private val loading = Loading(root.findViewById(R.id.shell_loading)) {
        activity.getString(if (page.listens) R.string.shell_fetching else R.string.shell_connecting)
    }
    private val worker = Executors.newSingleThreadExecutor()
    private val page = Page(server, ::heard)
    private val ear = Ear(view, around.voice, page::tell)
    private val launchers = mutableListOf<ActivityResultLauncher<*>>()

    /** The sign-in that the browser is busy with. */
    private var signIn: SignIn? = null
    private var shared: Shared? = null
    private var sharedWith: String? = null
    private var place: Place? = null

    /** What the panel over the page is there for; null: it is not there. */
    private var panel: Panel? = null
    private var asked = 0
    private var ownBack: Runnable? = null

    /** The page has a list that comes from the edge, and nothing is open over it. */
    private var listCloses = false
    private var count = 0
    private var look: Message.Look? = null
    private var listen: Message.Listen? = null

    /** The page's own wish for the microphone, while Android asks. */
    private var recording: PermissionRequest? = null
    private var wanted = emptyList<String>()
    private var idle: Consumer<Boolean>? = null
    private var over = false
    private val files: FileChooser
    private val browser: ActivityResultLauncher<Intent>
    private val microphone: ActivityResultLauncher<String>

    /** Where the page is. */
    val url: String? get() = view.url

    /** The page is there and can be told things. */
    val listens: Boolean get() = page.listens

    private enum class Panel { SIGN_IN, PROBLEM }

    /** [id]: a conversation; null: the dialog for a new one. */
    private class Place(val id: String?)

    init {
        root.setBackgroundColor(root.context.getColor(R.color.shell_ground))
        frame.addView(root)
        prepare()
        root.findViewById<ImageView>(R.id.shell_icon).setImageDrawable(activity.applicationInfo.loadIcon(activity.packageManager))
        root.findViewById<Button>(R.id.shell_act).setOnClickListener { if (panel == Panel.SIGN_IN) startSignIn() else retry() }
        with(root.findViewById<Button>(R.id.shell_other)) {
            text = around.other
            visibility = if (around.other == null) View.GONE else View.VISIBLE
            setOnClickListener { around.other() }
        }
        // Not bound to the activity's start, as an app may bring the page in later. They end with the shell
        val registry = activity.activityResultRegistry
        files = FileChooser(activity, object : FileChooser.Around {
            override val sheet get() = around.sheet
            override val look get() = colors()

            /** The page that asked is not there any more: the next one gets them as if they were shared. */
            override fun late(files: List<Uri>) {
                val talk = talkIn(url)
                share({ Shared.of(activity, "", files) }, { talk })
            }
        }, object : FileChooser.Launchers {
            override fun <I, O> register(key: String, contract: ActivityResultContract<I, O>, answer: ActivityResultCallback<O>) =
                registry.register("shell-$key", contract, answer).also(launchers::add)
        })
        browser = AuthTabIntent.registerActivityResultLauncher(object : ActivityResultCaller {
            override fun <I, O> registerForActivityResult(contract: ActivityResultContract<I, O>, callback: ActivityResultCallback<O>) =
                registry.register("shell-browser", contract, callback).also(launchers::add)

            override fun <I, O> registerForActivityResult(contract: ActivityResultContract<I, O>, registry: ActivityResultRegistry, callback: ActivityResultCallback<O>) =
                registerForActivityResult(contract, callback)
        }) { answer ->
            // Without a tab of this kind the answer comes as an intent, and this says nothing
            if (answer.resultCode == AuthTabIntent.RESULT_OK) signedIn(answer.resultUri?.toString())
        }
        microphone = registry.register("shell-microphone", ActivityResultContracts.RequestPermission()) { granted ->
            listen?.let { if (granted) ear.start(it) else page.tell(Told.heardAll("not-allowed")) }
            listen = null
            recording?.let { if (granted) it.grant(it.resources) else it.deny() }
            recording = null
        }.also(launchers::add)
    }

    /** Loads the page: where it was, if [saved] has that, else [url], if it is one of the server's. */
    @JvmOverloads
    fun start(saved: Bundle? = null, url: String? = null) {
        look = Kept.look(activity)?.also(around::look)
        dress()
        load()
        signIn = saved?.getString("verifier")?.let(::SignIn)
        saved?.let(files::restore)
        val before = saved?.getBundle("page")
        if (before == null || view.restoreState(before) == null) {
            view.loadUrl(saved?.getString("url")?.takeIf(server::owns) ?: url?.takeIf(server::owns) ?: server.at("/"))
        }
    }

    fun save(to: Bundle) {
        to.putString("verifier", signIn?.verifier)
        to.putString("url", view.url)
        files.save(to)
        val page = Bundle().also(view::saveState)
        // Android ends an app that wants to keep more than it can take
        if (size(page) < 200_000) to.putBundle("page", page)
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

    /** The app is in front again. */
    fun resume() {
        loading.resume()
        tellApp()
        files.refresh()
    }

    /** Nobody is heard while the app is not in front. */
    fun pause() {
        ear.stop()
        CookieManager.getInstance().flush()
    }

    /** The app's own lock is over the page. */
    fun covered() = files.covered()

    fun destroy() {
        if (over) return
        over = true
        files.covered()
        ear.drop()
        loading.drop()
        view.removeCallbacks(silent)
        launchers.forEach { it.unregister() }
        worker.shutdown()
        page.left()
        (root.parent as? ViewGroup)?.removeView(root)
        view.destroy()
    }

    /** The whole of it, page and panel. */
    fun setVisible(on: Boolean) {
        root.visibility = if (on) View.VISIBLE else View.GONE
        loading.setVisible(on)
        if (!on) ear.stop()
    }

    fun setBackgroundColor(color: Int) = root.setBackgroundColor(color)

    /** The page takes the keyboard. */
    fun focus() = view.requestFocus()

    /** Room around the page and its panel: the keyboard's, and that of the bars where the page cannot leave it by itself. */
    fun room(left: Int, top: Int, right: Int, bottom: Int) = root.setPadding(left, top, right, bottom)

    /** What the system's bars cover, for what is not the page: that one learns it from the WebView. */
    fun pad(left: Int, top: Int, right: Int, bottom: Int) = cover.updatePadding(left, top, right, bottom)

    // --- what the app wants of the page

    /** Opens a conversation by the page's id of it, or the dialog for a new one; as soon as the page is there. */
    fun open(id: String?) {
        place = Place(id)
        handOn()
    }

    /** The page's own list of conversations is open, since [menu]. */
    var listOpen = false
        private set

    /** Opens the page's own list of conversations. False: there is none, or it shows anyway. */
    fun menu(): Boolean {
        if (panel != null || !page.listens || !listCloses) return false
        listOpen = true
        page.tell(Told.menu())
        return true
    }

    /** Hands the page what [read] gets, off the main thread; [to]: the conversation that it is for, if that is known. */
    @JvmOverloads
    fun share(read: Callable<Shared>, to: () -> String? = { null }) = work {
        try {
            val with = to()
            val got = read.call()
            activity.runOnUiThread {
                shared = got
                sharedWith = with
                handOn()
            }
        } catch (_: Shared.TooLarge) {
            toast(R.string.shell_share_too_large)
        } catch (_: IOException) {
            toast(R.string.shell_share_unreadable)
        } catch (_: SecurityException) {
            toast(R.string.shell_share_unreadable)
        }
    }

    /** Images for a prompt that has the focus: they go in at once, and nothing takes the keyboard away. */
    private fun attach(to: String, images: List<HarnessView.Image>, read: () -> Unit) = work {
        try {
            val got = Shared.images(activity, images)
            ui {
                if (!page.files) return@ui toast(R.string.shell_old_webview)
                page.tell(Told.pasted(to, got))
                got.forEach { page.tell(it.bytes) }
            }
        } catch (_: Shared.TooLarge) {
            toast(R.string.shell_share_too_large)
        } catch (_: IOException) {
            toast(R.string.shell_share_unreadable)
        } catch (_: RuntimeException) {
            // Another app's provider, with whatever is wrong in it
            toast(R.string.shell_share_unreadable)
        } finally {
            read()
        }
    }

    /** Gives the page what was shared, or where to go, once it is there. */
    private fun handOn() {
        if (!page.listens) return
        place?.let { page.tell(Told.open(it.id)) }
        place = null
        val what = shared ?: return
        shared = null
        val files = if (page.files) what.files else emptyList()
        if (files.size < what.files.size) toast(R.string.shell_old_webview)
        if (files.isEmpty() && what.text.isEmpty()) return
        page.tell(Told.shared(what.text, files, sharedWith))
        files.forEach { page.tell(it.bytes) }
    }

    private fun font(of: Message.Use) = worker.execute {
        val font = if (page.files) around.font(of) else null
        ui {
            // One after the other: the page takes the bytes that follow for this font
            page.tell(Told.font(of, font?.name))
            font?.let { page.tell(it.bytes) }
        }
    }

    /** Something that [Around] says has changed. */
    fun tellApp() {
        if (page.listens) page.tell(Told.app(Ear.works(activity), page.files, around))
    }

    /** Of [Around.bell]: how it is now, and what went wrong. */
    fun tellBell(on: Boolean, problem: String?) = page.tell(Told.bell(on, problem))

    /** Whether the page could go now without a loss: no draft, no upload, nothing being said, chosen or signed in to. */
    fun idle(answer: Consumer<Boolean>) {
        when {
            signIn != null || shared != null || place != null || files.busy -> answer.accept(false)
            panel != null -> answer.accept(true)
            // It is still loading, or says nothing
            !page.listens -> answer.accept(false)
            else -> {
                idle = answer
                page.tell(Told.busy())
            }
        }
    }

    // --- the page

    @SuppressLint("SetJavaScriptEnabled")
    private fun prepare() {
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
        view.onImages = ::attach
        view.webViewClient = Client()
        view.webChromeClient = Chrome()
        view.setDownloadListener { url, _, disposition, _, _ -> download(url, disposition) }
        page.listenTo(view)
    }

    private fun heard(message: Message) {
        when (message) {
            is Message.Ready -> {
                view.quotable = false
                view.takes = null
                view.edge = false
                listCloses = false
                listOpen = false
                // It was signed out, or the server was not there, until now
                if (panel != null) load()
                show(null)
                view.removeCallbacks(silent)
                loading.say()
                // An older page does not tell when it has drawn itself, but does so soon
                if (!message.draws) view.postDelayed(shown, 300)
                around.awake(false)
                tellApp()
                handOn()
            }

            Message.Drawn -> loading.end()
            is Message.Quotable -> view.quotable = message.on
            is Message.Takes -> view.takes = message.to
            is Message.Edge -> {
                view.edge = message.on && around.edge
                listCloses = message.on
                if (message.on) listOpen = false
            }

            is Message.Waiting -> around.waiting(message.prompts)
            is Message.Look -> {
                if (look != message) Kept.look(activity, message)
                look = message
                dress()
                around.look(message)
            }

            is Message.Back -> if (asked != 0) {
                asked = 0
                if (!message.taken) backInHistory()
            }

            is Message.Busy -> {
                idle?.accept(!message.on)
                idle = null
            }

            is Message.Listen -> listen(message)
            is Message.Languages -> {
                wanted = message.wanted
                tellLanguages()
            }
            is Message.Fetch -> {
                val own = around.voice.takeIf { message.own }
                if (own != null) own.fetch(message.language, ::tellLanguages) else Languages.fetch(activity, message.language, ::tellLanguages)
            }
            is Message.Hush -> {
                // Also while Android still asks whether it may
                listen = null
                if (message.drop) ear.drop() else ear.stop()
            }
            is Message.Bell -> around.bell(message.on)
            is Message.Awake -> around.awake(message.on)
            Message.Options -> around.options()
            is Message.Talks -> around.talks(message.all)
            is Message.Font -> font(message.of)
            is Message.Swiped -> around.swiped(message.right)
            is Message.Terminal -> page.tell(Told.terminal(around.terminal(message.host, message.window)))
        }
    }

    private inner class Client : WebViewClient() {
        /** The navigation that failed: its end must not hide that. */
        private var failed = false

        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            val url = request.url.toString()
            if (!request.isForMainFrame) return !server.owns(url)
            // Signed out on purpose: that is for all of the app. A session that only ran out is not
            if (url == server.at("/auth/signed-out")) {
                around.signedOut()
                // Else the session comes back if the app is ended now, before the WebView writes that it is gone
                CookieManager.getInstance().flush()
            }
            when (wayOf(server, url, request.hasGesture())) {
                Way.HERE -> return false
                Way.SIGN_IN -> if (request.hasGesture()) startSignIn() else show(Panel.SIGN_IN)
                Way.OUTSIDE -> leave(url)
                Way.NOWHERE -> Unit
            }
            return true
        }

        /** Also from one conversation to the next. */
        override fun doUpdateVisitedHistory(view: WebView, url: String, again: Boolean) = around.at(url)

        override fun onPageStarted(view: WebView, url: String, icon: Bitmap?) {
            failed = false
            page.left()
            // Nobody is there who would show that it listens
            ear.drop()
            this@HarnessShell.view.takes = null
            if (panel == null) load()
        }

        override fun onPageFinished(view: WebView, url: String) {
            if (!failed && panel == Panel.PROBLEM) show(null)
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (!request.isForMainFrame) return
            failed = true
            show(Panel.PROBLEM, activity.getString(if (error.errorCode == ERROR_HOST_LOOKUP) R.string.shell_unknown_host else R.string.shell_no_answer))
        }

        /** The page itself is kept in the app and comes even then, but not before it was there once. */
        override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
            if (!request.isForMainFrame || response.statusCode < 500) return
            failed = true
            show(Panel.PROBLEM, activity.getString(R.string.shell_server_error, response.statusCode))
        }

        /** Never past it: this page can run commands. */
        override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
            handler.cancel()
            failed = true
            show(Panel.PROBLEM, activity.getString(R.string.shell_untrusted))
        }

        /** This WebView is of no more use: the app makes a new shell. */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            page.left()
            around.gone()
            return true
        }
    }

    private inner class Chrome : WebChromeClient() {
        override fun onShowFileChooser(view: WebView, callback: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
            files.choose(callback, params)
            return true
        }

        /** The page records for our own server's recognizer, where that was chosen. It never gets the camera. */
        override fun onPermissionRequest(request: PermissionRequest) {
            val sound = request.resources.all { it == PermissionRequest.RESOURCE_AUDIO_CAPTURE }
            if (!sound || !server.owns(request.origin.toString())) return request.deny()
            if (activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) return request.grant(request.resources)
            recording?.deny()
            recording = request
            microphone.launch(Manifest.permission.RECORD_AUDIO)
        }

        override fun onPermissionRequestCanceled(request: PermissionRequest) {
            if (recording === request) recording = null
        }
    }

    private fun leave(url: String) {
        try {
            activity.startActivity(Intent(Intent.ACTION_VIEW, url.toUri()).addCategory(Intent.CATEGORY_BROWSABLE))
        } catch (_: ActivityNotFoundException) {
            toast(R.string.shell_no_app)
        }
    }

    private fun download(url: String, disposition: String?) = work {
        try {
            val name = Saved.save(activity.contentResolver, server, url, disposition)
            activity.runOnUiThread { Toast.makeText(activity, activity.getString(R.string.shell_saved, name), Toast.LENGTH_LONG).show() }
        } catch (_: IOException) {
            toast(R.string.shell_not_saved)
        }
    }

    private fun work(what: () -> Unit) {
        try {
            worker.execute(what)
        } catch (_: RejectedExecutionException) {
            // It is over
        }
    }

    private fun toast(text: Int) = activity.runOnUiThread { Toast.makeText(activity, text, Toast.LENGTH_LONG).show() }

    // --- signing in

    private fun startSignIn() {
        val new = SignIn.new()
        signIn = new
        show(Panel.SIGN_IN)
        try {
            AuthTabIntent.Builder().build().launch(browser, new.start(server, around.client).toUri(), around.client.scheme)
        } catch (_: ActivityNotFoundException) {
            toast(R.string.shell_no_browser)
        }
    }

    /** The address that the browser came back to. Counts only while this shell waits for it. */
    fun signedIn(url: String?) {
        val code = SignIn.codeIn(url, around.client) ?: return
        // Not one that this app began
        val begun = signIn ?: return
        signIn = null
        show(Panel.SIGN_IN, activity.getString(R.string.shell_signing_in))
        work {
            try {
                val cookie = begun.redeem(server, code)
                ui { CookieManager.getInstance().setCookie(server.origin, cookie) { if (!over) reload() } }
            } catch (_: SignIn.Refused) {
                ui { show(Panel.SIGN_IN, activity.getString(R.string.shell_expired)) }
            } catch (e: IOException) {
                ui { show(Panel.SIGN_IN, activity.getString(reason(e))) }
            }
        }
    }

    private fun ui(what: () -> Unit) = activity.runOnUiThread { if (!over) what() }

    /** Where it was, if it was somewhere: the page keeps its place and what was typed. */
    private fun reload() {
        CookieManager.getInstance().flush()
        val url = view.url
        if (url != null && server.owns(url) && wayOf(server, url, false) == Way.HERE && url.startsWith(server.at("/#"))) view.reload()
        else view.loadUrl(server.at("/"))
    }

    fun retry() {
        show(null)
        load()
        val url = view.url
        if (url != null && server.owns(url)) view.reload() else view.loadUrl(server.at("/"))
    }

    // --- over the page

    /** The logo, until the page has drawn itself. */
    private fun load() {
        loading.begin()
        view.removeCallbacks(silent)
        view.postDelayed(silent, SILENT)
    }

    private val shown = Runnable { loading.end() }

    /** The WebView itself gives up after minutes only. If the page comes after all, it takes the panel's place. */
    private val silent = Runnable { if (loading.on && !page.listens) show(Panel.PROBLEM, activity.getString(R.string.shell_no_answer)) }

    /** Android's splash screen shows [R.drawable.shell_mark] and is about to go. */
    fun takeOver() = loading.takeOver()

    private fun dress() {
        val now = colors()
        root.setBackgroundColor(now.ground)
        loading.dress(now.ground, own(now.dark))
    }

    private fun show(what: Panel?, text: String? = null) {
        val covered = panel != null
        panel = what
        if (what != null) {
            loading.drop()
            view.removeCallbacks(silent)
        }
        cover.visibility = if (what == null) View.GONE else View.VISIBLE
        view.visibility = if (what == null) View.VISIBLE else View.INVISIBLE
        if (what == null) {
            // Else the first key only finds its way to it
            if (covered && view.isShown) view.requestFocus()
            return
        }
        val signsIn = what == Panel.SIGN_IN
        root.findViewById<TextView>(R.id.shell_title).setText(if (signsIn) R.string.shell_signed_out else R.string.shell_not_there)
        root.findViewById<TextView>(R.id.shell_text).text = text ?: activity.getString(R.string.shell_sign_in_how)
        root.findViewById<TextView>(R.id.shell_address).text = server.origin.removePrefix("https://")
        val act = root.findViewById<Button>(R.id.shell_act)
        act.setText(if (signsIn) R.string.shell_sign_in else R.string.shell_retry)
        act.setCompoundDrawablesRelativeWithIntrinsicBounds(if (signsIn) R.drawable.shell_sign_in else R.drawable.shell_retry, 0, 0, 0)
    }

    /** The page's colours, and the shell's own for what it does not tell: dark or light as the page is, whatever Android is. */
    private fun colors(): Look {
        val page = look
        val dark = page?.dark ?: (activity.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES)
        val own = own(dark)
        return Look(page?.color ?: own.getColor(R.color.shell_ground), dark, page?.act ?: own.getColor(R.color.shell_act))
    }

    private fun own(dark: Boolean): Context {
        val now = Configuration(activity.resources.configuration)
        now.uiMode = now.uiMode and Configuration.UI_MODE_NIGHT_MASK.inv() or if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
        return activity.createConfigurationContext(now)
    }

    // --- Back

    /** First what is open in the page; then [instead], or without it the page's history and then [Around.leave]. */
    @JvmOverloads
    fun back(instead: Runnable? = null) {
        ownBack = instead
        if (panel != null || !page.listens) return backInHistory()
        val this_one = ++count
        asked = this_one
        page.tell(Told.back())
        // A page that hangs must not hold it up
        view.postDelayed({
            if (asked != this_one || over) return@postDelayed
            asked = 0
            backInHistory()
        }, 500)
    }

    private fun backInHistory() {
        ownBack?.let { return it.run() }
        if (panel == null && view.canGoBack()) view.goBack() else around.leave()
    }

    // --- dictation

    private fun listen(ask: Message.Listen) {
        if (activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) return ear.start(ask)
        listen = ask
        microphone.launch(Manifest.permission.RECORD_AUDIO)
    }

    private fun tellLanguages() {
        if (over) return
        Languages.of(activity, fresh = true) { android ->
            val own = around.voice
            if (own == null) page.tell(Told.languages(android, null, Languages.NONE))
            else own.languages(wanted) { page.tell(Told.languages(android, own.name, it)) }
        }
    }

    companion object {
        /** How long a page may say nothing. */
        private const val SILENT = 15_000L

        /** Whether this phone's WebView can give the line to one origin only. Without that there is no shell. */
        @JvmStatic
        fun works(): Boolean = try {
            WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)
        } catch (_: RuntimeException) {
            // No WebView, or one that is being updated right now
            false
        }

        /**
         * Starts Android's WebView, and nothing in it, so that a shell that is made later is there sooner. For an app
         * that has something else to show first; at a moment when it is not busy.
         */
        @JvmStatic
        @OptIn(WebViewCompat.ExperimentalAsyncStartUp::class)
        fun prepare(context: Context) {
            val background = Executors.newSingleThreadExecutor()
            try {
                val how = WebViewStartUpConfig.Builder(background).setShouldRunUiThreadStartUpTasks(true).build()
                val done = object : WebViewOutcomeReceiver<WebViewStartUpResult, WebViewStartupException> {
                    override fun onResult(result: WebViewStartUpResult) = background.shutdown()

                    // As in works(); the shell itself will tell
                    override fun onError(error: WebViewStartupException) = background.shutdown()
                }
                WebViewCompat.startUpWebView(context.applicationContext, how, done)
            } catch (_: RuntimeException) {
                background.shutdown()
            }
        }

        /** The id of the conversation that an address of the page shows. */
        @JvmStatic
        fun talkIn(page: String?): String? =
            page?.substringAfter("/#/s/", "")?.substringBefore('/')?.takeIf { it.isNotEmpty() }?.let(Uri::decode)

        /** Without what an app's own theme puts in the place of Android's buttons. */
        internal fun plainInflater(context: Context, theme: Int): LayoutInflater =
            LayoutInflater.from(context.applicationContext).cloneInContext(ContextThemeWrapper(context, theme))
    }
}
