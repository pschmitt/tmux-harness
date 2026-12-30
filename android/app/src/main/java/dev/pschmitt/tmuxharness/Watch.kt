package dev.pschmitt.tmuxharness

import android.app.AlarmManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import dev.pschmitt.tmuxharness.shell.request
import java.io.IOException
import java.util.UUID
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/**
 * Holds the connection that notifications come over. It lets the phone sleep: the gateway asks for a sign of life every
 * ten minutes only, collects what is not urgent for a minute, and sends at once what somebody has to know. Without a
 * network nothing is tried, and nothing here runs by a clock but the look whether the connection still works. Only
 * while the screen is on and shows an agent at work, the news come every few seconds.
 */
class Watch : Service() {
    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private var line: Line? = null
    private var news = News()
    private lateinit var bell: Bell
    private lateinit var turns: Turns
    private var wait = FIRST
    private var network: Network? = null
    private var shown = false
    private val again = Runnable(::connect)

    private val networks = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            main.post {
                if (this@Watch.network == network) return@post
                this@Watch.network = network
                wait = FIRST
                reconnect()
            }
        }

        override fun onLost(network: Network) {
            main.post {
                if (this@Watch.network != network) return@post
                this@Watch.network = null
                quiet()
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        running = this
        Alerts.channels(this)
        bell = Bell(Known(this).marks)
        turns = Turns(Known(this).away.orEmpty())
        // One of a time before that nobody takes away any more
        Live.over(this)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(networks, main)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Android gives five seconds for this, whatever it was started for
        try {
            if (Build.VERSION.SDK_INT >= 34) startForeground(Alerts.LINE, Alerts.line(this), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            else startForeground(Alerts.LINE, Alerts.line(this))
            shown = true
        } catch (_: IllegalStateException) {
            // Android ended the app, began the service again and does not let it stay: until the app is opened
            if (!shown) {
                stopSelf()
                return START_NOT_STICKY
            }
        }
        if (!Alerts.on(this) || Settings(this).server == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        when (intent?.action) {
            RESPOND, REPLY, STOP -> answer(intent)
            else -> if (line == null) connect()
        }
        return START_STICKY
    }

    override fun onDestroy() {
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networks)
        main.removeCallbacksAndMessages(null)
        getSystemService(AlarmManager::class.java).cancel(alarm())
        screen(false)
        Live.over(this)
        line?.close()
        line = null
        worker.shutdown()
        running = null
        super.onDestroy()
    }

    // --- the connection

    private fun connect() {
        main.removeCallbacks(again)
        if (line != null || network == null) return
        val server = Settings(this).server ?: return stopSelf()
        val token = Token(this).read() ?: return lost()
        val since = if (news.at.isEmpty()) "" else "&since=${Uri.encode(news.at)}"
        var mine: Line? = null
        paced = pace()
        val steps = if (paced == BRISK) "&steps=1" else ""
        val new = Line(server, token, "/app/v1/stream?deflate=1&pace=$paced&ping=$PING$steps$since", { text ->
            main.post { if (line == mine) take(text) }
        }, { status ->
            main.post { if (line == mine) ended(status) }
        })
        mine = new
        line = new
        new.start()
        alarmIn(PING + 90)
    }

    private fun reconnect() {
        line?.close()
        line = null
        connect()
    }

    private fun ended(status: Int) {
        line = null
        if (status == 401) return lost()
        quiet()
        if (network == null) return
        main.postDelayed(again, wait * 1000L)
        // While the phone sleeps the clock of the handler stands still
        alarmIn(wait + 5)
        wait = (wait * 2).coerceAtMost(LAST)
    }

    /** The token was ended in the page, or its key is gone. */
    private fun lost() {
        Alerts.off(this)
        Alerts.ended(this)
        stopSelf()
    }

    /** From the alarm: whether the connection still works. The gateway ends one that does not answer, but a phone may not hear of that. */
    private fun look() {
        // Before Android takes it away as forgotten
        card = card?.copy(rows = turns.rows)
        post()
        val line = line ?: return connect()
        val quiet = (SystemClock.elapsedRealtime() - line.heardAt) / 1000
        if (quiet > PING + 60) reconnect() else alarmIn(PING + 90 - quiet.toInt())
    }

    private fun alarm() = PendingIntent.getBroadcast(this, 0, Intent(this, Starts::class.java).setAction(LOOK), PendingIntent.FLAG_IMMUTABLE)

    private fun alarmIn(seconds: Int) = getSystemService(AlarmManager::class.java)
        .setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, SystemClock.elapsedRealtime() + seconds * 1000L, alarm())

    /** An answer is still to come, and nobody should have to wait a minute for it. */
    private var hurry = false
    private var paced = PACE
    private val calm = Runnable {
        hurry = false
        rhythm()
    }

    private fun pace() = if (hurry) 1 else if (card != null && awake()) BRISK else PACE

    private fun rhythm() {
        val line = line ?: return
        val pace = pace()
        if (pace == paced) return
        paced = pace
        // They change all the time, and are worth it only while somebody can see them
        val steps = pace == BRISK
        if (!steps) news.forgetSteps()
        worker.execute { line.say(JSONObject(mapOf("type" to "rhythm", "pace" to pace, "ping" to PING, "steps" to steps)).toString()) }
    }

    private fun take(text: String) {
        val message = try {
            JSONObject(text)
        } catch (_: JSONException) {
            return
        }
        if (message.optString("type") != "news") return
        wait = FIRST
        lost = false
        main.removeCallbacks(losing)
        news.take(message)
        val talks = news.talks()
        val changes = bell.hear(talks, news.away())
        for (id in changes.over) Alerts.over(this, id)
        // The page that is looked at rings by itself
        if (!MainActivity.inFront) changes.ring.forEach { Alerts.tell(this, it, chip = asks(it)) }
        changes.more.filter { Alerts.shows(this, it.id) }.forEach { Alerts.tell(this, it, again = true, chip = asks(it)) }
        turns.hear(talks, news.away())
        keep()
        show()
        if (changes.ring.any { it.state == "done" && it.said.isEmpty() }) {
            hurry = true
            rhythm()
            main.removeCallbacks(calm)
            main.postDelayed(calm, 15_000)
        }
        if (changes.over.isNotEmpty() || changes.ring.isNotEmpty() || Known(this).marks == null) Known(this).marks = bell.known()
        Widget.draw(this, talks)
    }

    // --- the agents at work

    private var card: Live.Card? = null
    private var postedAt = 0L
    private var lost = false

    /** The conversation whose question is beside the clock: only one is, and the work gives way to it. */
    private var asker: String? = null
    private val later = Runnable(::show)
    private val losing = Runnable {
        lost = true
        show()
    }

    private val screens = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            rhythm()
            show()
        }
    }
    private var seesScreen = false

    private fun awake() = getSystemService(PowerManager::class.java).isInteractive

    private fun screen(on: Boolean) {
        if (on == seesScreen) return
        seesScreen = on
        if (!on) return unregisterReceiver(screens)
        registerReceiver(screens, IntentFilter(Intent.ACTION_SCREEN_ON).apply { addAction(Intent.ACTION_SCREEN_OFF) })
    }

    private fun asks(talk: Talk): Boolean {
        if (talk.state != "waiting" || !Settings(this).live) return false
        if (asker == null || !Alerts.shows(this, asker!!)) asker = talk.id
        return asker == talk.id
    }

    /** No connection: a short gap is nobody's business, a longer one makes what is shown a guess. */
    private fun quiet() {
        if (card != null && !lost && !main.hasCallbacks(losing)) main.postDelayed(losing, GAP)
    }

    /** What is shown of the work, as far as that changed. A step is not worth it on a dark screen, nor each one of many. */
    private fun show() {
        main.removeCallbacks(later)
        val settings = Settings(this)
        val rows = if (settings.live) turns.rows else emptyList()
        if (rows.isEmpty()) {
            if (card != null) Live.over(this)
            card = null
            lost = false
            main.removeCallbacks(losing)
        } else {
            asker = asker?.takeIf { Alerts.shows(this, it) }
            val next = Live.Card(rows, lost, asker == null, settings.lock, settings.answers && !settings.lock)
            if (next == card) return
            if (next.continues(card)) {
                if (!awake()) return
                val wait = OFTEN - (SystemClock.elapsedRealtime() - postedAt)
                if (wait > 0) {
                    main.postDelayed(later, wait)
                    return
                }
            }
            card = next
            post()
        }
        screen(card != null)
        rhythm()
    }

    private fun post() {
        postedAt = SystemClock.elapsedRealtime()
        Live.show(this, card ?: return)
    }

    private fun keep() {
        val away = turns.known()
        if (away != Known(this).away.orEmpty()) Known(this).away = away
    }

    private fun putAway(ids: List<String>) {
        turns.putAway(ids)
        keep()
        show()
    }

    // --- answers from a notification

    private fun answer(intent: Intent) {
        val id = intent.getStringExtra("id") ?: return
        val title = intent.getStringExtra("title").orEmpty()
        val server = Settings(this).server ?: return
        val token = Token(this).read() ?: return
        val stops = intent.action == STOP
        val responds = intent.action == RESPOND || stops
        val words = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(WORDS)?.toString()?.trim()
        if (!responds && words.isNullOrEmpty()) return
        val failed = if (stops) getString(R.string.not_stopped) else if (responds) getString(R.string.not_answered) else getString(R.string.not_sent, words)
        // The daemon would stop whatever runs by now
        val over = stops && turns.rows.none { it.id == id && it.works && it.start == intent.getLongExtra("start", 0) }
        if (over || !Alerts.mayAnswer(this)) return Alerts.failed(this, id, title, failed)
        val (what, body) = if (stops) {
            "respond" to JSONObject(mapOf("action" to "interrupt"))
        } else if (responds) {
            "respond" to JSONObject(mapOf("action" to intent.getStringExtra("action"), "dialogId" to intent.getStringExtra("dialog")))
        } else {
            "send" to JSONObject(mapOf("text" to words, "images" to JSONArray(), "clearFirst" to true, "operationId" to UUID.randomUUID().toString()))
        }
        val host = id.substringBefore('/', "")
        val path = (if (host.isEmpty()) "" else "/h/${Uri.encode(host)}") + "/v1/sessions/${Uri.encode(id.substringAfter('/'))}/$what"
        worker.execute {
            val done = try {
                server.request(path, body.toString(), token = token) { it.responseCode in 200..299 }
            } catch (_: IOException) {
                false
            }
            if (done) Alerts.over(this, id) else Alerts.failed(this, id, title, failed)
        }
    }

    companion object {
        const val RESPOND = "respond"
        const val REPLY = "reply"
        const val STOP = "stop"
        const val PUT_AWAY = "away"
        const val WORDS = "words"
        const val LOOK = "look"
        private var running: Watch? = null

        /** Seconds: between two news that are not urgent, between signs of life, and until the next try. */
        private const val PACE = 60
        private const val BRISK = 5
        private const val PING = 600
        private const val FIRST = 2
        private const val LAST = 300

        /** Milliseconds: between two pictures of the same work, and until a lost connection is worth a word. */
        private const val OFTEN = 3_000L
        private const val GAP = 20_000L

        fun start(context: Context) {
            try {
                context.startForegroundService(Intent(context, Watch::class.java))
            } catch (_: IllegalStateException) {
                // Not from the background; the app does it when it is opened
            }
        }

        fun look(context: Context) = running?.look() ?: start(context)

        /** A setting changed what is shown. */
        fun again() {
            running?.show()
        }

        fun putAway(ids: List<String>) {
            running?.putAway(ids)
        }
    }
}

/** Goes on after the phone was started or the app updated, and looks after the connection when it is time. */
class Starts : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Intent.ACTION_MY_PACKAGE_REPLACED) Updates.arrive(context)
        if (!Alerts.on(context)) return
        when (intent.action) {
            Watch.PUT_AWAY -> Watch.putAway(intent.getStringArrayExtra("ids").orEmpty().toList())
            Watch.LOOK -> Watch.look(context)
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> Watch.start(context)
        }
    }
}
