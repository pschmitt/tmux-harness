package dev.pschmitt.tmuxharness

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.os.storage.StorageManager
import android.text.format.DateFormat
import android.text.format.Formatter
import androidx.core.content.IntentCompat
import androidx.core.content.edit
import dev.pschmitt.tmuxharness.shell.upTo
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.DigestInputStream
import java.security.MessageDigest
import java.util.Date
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/**
 * The app updates itself from the project's own releases. All that decides is in [Update]; this asks GitHub, fetches, checks
 * and installs, one thing at a time. Whatever goes wrong before the very end leaves the installed app as it is.
 */
object Updates {
    enum class Step(val text: Int) {
        CHECKING(R.string.update_checking),
        LOADING(R.string.update_loading),
        VERIFYING(R.string.update_verifying),
        INSTALLING(R.string.update_installing),
    }

    /** [problem]: why the last one did not work. */
    data class Now(val step: Step? = null, val done: Long = 0, val size: Long = 0, val problem: String? = null)

    /** Said to people as it is. [passes]: it is over by itself after a while, so one that nobody asked for just comes again. */
    private class Problem(val text: String, val passes: Boolean = false) : IOException(text)
    private class Cancelled : IOException()

    private val worker = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    val watchers = CopyOnWriteArraySet<() -> Unit>()

    @Volatile var now = Now()
        private set
    @Volatile private var cancelled = false

    /** Nobody has asked for what goes on. */
    @Volatile private var unasked = false
    @Volatile private var line: HttpURLConnection? = null

    /** Android's question whether to install, if nobody was there to be asked. */
    @Volatile var question: Intent? = null

    /** Only what the project's CI has signed can be replaced by what it has signed. */
    fun possible(context: Context): Boolean {
        if (BuildConfig.UPDATE_API.isEmpty() || BuildConfig.COMMIT.isEmpty()) return false
        return BuildConfig.CERTIFICATE.isEmpty() || installed(context).certificates == setOf(BuildConfig.CERTIFICATE)
    }

    class Kept(context: Context) {
        private val kept = context.getSharedPreferences("updates", Context.MODE_PRIVATE)

        /** What was found, unless it is installed by now. */
        var found: Update?
            get() = Update.parse(kept.getString("found", null))?.takeIf { it.code > BuildConfig.VERSION_CODE }
            set(update) = kept.edit { putString("found", update?.json()) }
        var at: Long
            get() = kept.getLong("at", 0)
            set(at) = kept.edit { putLong("at", at) }

        /** The newest commit, and the mark with which GitHub says that this has not changed. */
        var newest: Pair<String, String>?
            get() = kept.getString("newest", null)?.split(' ', limit = 2)?.takeIf { it.size == 2 }?.let { it[0] to it[1] }
            set(newest) = kept.edit { putString("newest", newest?.let { "${it.first} ${it.second}" }) }

        /** What a notification has told already. */
        var told: String?
            get() = kept.getString("told", null)
            set(told) = kept.edit { putString("told", told) }

        /** An update is about to end the app, which was on this page. */
        fun leave(url: String?, shown: Boolean) = kept.edit(commit = true) {
            putInt("from", BuildConfig.VERSION_CODE)
            putString("url", url)
            putBoolean("shown", shown)
            putLong("left", System.currentTimeMillis())
        }

        fun stay() = kept.edit(commit = true) {
            remove("from")
            remove("url")
            remove("shown")
            remove("left")
        }

        /** The app is newer than when it left. [shown]: and it is opened again by itself. */
        fun arrived(): Boolean = kept.getInt("from", 0) in 1 until BuildConfig.VERSION_CODE
        val shown get() = kept.getBoolean("shown", false)

        /** Where the page was, once, and not days later. */
        fun url(): String? = kept.getString("url", null)
            ?.takeIf { arrived() && System.currentTimeMillis() - kept.getLong("left", 0) in 0..TimeUnit.HOURS.toMillis(12) }
    }

    // --- what the page of the settings and the jobs do

    fun check(context: Context, alone: Boolean = false, done: (Boolean) -> Unit = {}) = begin(context, alone, done) { app ->
        show(app, Now(Step.CHECKING))
        look(app)
    }

    /** [alone]: nobody has asked for it, so nobody is asked either. */
    fun install(context: Context, alone: Boolean = false, done: (Boolean) -> Unit = {}) = begin(context, alone, done) { app ->
        wantsNothing(app)
        val file = load(app)
        show(app, Now(Step.VERIFYING))
        val installed = installed(app)
        Update.refusal(installed, facts(app, file.first))?.let { throw Problem(app.getString(it.text)) }
        step()
        put(app, file.first, file.second, alone)
    }

    /** Stops at the next moment at which that is possible: not any more once Android has begun. */
    fun cancel(context: Context) {
        cancelled = true
        // It may wait for bytes. Not from the main thread, on which Android allows no network
        line?.let { line -> Thread { line.disconnect() }.start() }
        val asked = asked ?: return
        try {
            context.packageManager.packageInstaller.abandonSession(asked)
        } catch (_: SecurityException) {
            // Android is done with it already
        }
        over(context, null)
    }

    private fun begin(context: Context, alone: Boolean, done: (Boolean) -> Unit, work: (Context) -> Unit) {
        val app = context.applicationContext
        if (now.step != null) return done(false)
        cancelled = false
        unasked = alone
        worker.execute {
            var fine = false
            var problem: Problem? = null
            try {
                work(app)
                fine = true
            } catch (_: Cancelled) {
                // That was wanted
            } catch (e: Problem) {
                problem = e
            } catch (e: IOException) {
                if (!cancelled) problem = Problem(app.getString(if (full(e)) R.string.update_full else reasonOf(e)), passes = !full(e))
            }
            folder(app).deleteRecursively()
            // Android's own installer goes on when this is over
            if (asked == null) {
                val put = now.step != Step.CHECKING
                val told = problem?.takeUnless { alone && it.passes }
                Kept(app).stay()
                show(app, Now(problem = told?.text))
                if (put && told != null) failed(app, told.text, alone)
            }
            done(fine)
        }
    }

    private fun full(e: IOException) = e.message?.contains("ENOSPC") == true
    private fun reasonOf(e: IOException) = when (e) {
        is java.net.UnknownHostException -> R.string.update_offline
        else -> R.string.update_unreachable
    }

    private fun show(context: Context, what: Now) {
        now = what
        tell(context)
        main.post { watchers.forEach { it() } }
    }

    private fun step() {
        if (cancelled) throw Cancelled()
    }

    // --- GitHub

    private val source by lazy { Update.Source(BuildConfig.UPDATE_API, BuildConfig.UPDATE_FILES) }

    private fun look(context: Context) {
        val kept = Kept(context)
        val before = kept.newest
        val newest = fetch(context, source.newest, before?.second) { answer ->
            if (answer.responseCode == HttpURLConnection.HTTP_NOT_MODIFIED) return@fetch before?.first
            val commit = Update.newest(text(answer))
            val mark = answer.getHeaderField("ETag")
            if (commit != null && mark != null) kept.newest = commit to mark
            commit
        } ?: throw Problem(context.getString(R.string.update_strange))
        if (newest != kept.found?.commit) kept.found = compare(context, newest)
        kept.at = System.currentTimeMillis()
    }

    private fun compare(context: Context, newest: String): Update? {
        if (newest == BuildConfig.COMMIT) return null
        val ahead = Update.ahead(fetch(context, source.between(BuildConfig.COMMIT, newest), read = ::text))
            ?: throw Problem(context.getString(R.string.update_strange))
        if (ahead == 0) return null
        val changes = Update.changes(fetch(context, source.changes(newest, BuildConfig.COMMITTED), read = ::text), BuildConfig.COMMIT)
        return Update(newest, BuildConfig.VERSION_CODE + ahead, changes)
    }

    private fun text(answer: HttpURLConnection) = answer.inputStream.use { it.upTo(1024 * 1024) }.decodeToString()

    /** One request, over HTTPS and to the places of [Update.Source] only, also where it is sent on. */
    private fun <T> fetch(context: Context, from: String, mark: String? = null, read: (HttpURLConnection) -> T): T {
        var url = URL(from)
        repeat(5) {
            if (!source.trusts(url)) throw Problem(context.getString(R.string.update_elsewhere, url.host))
            step()
            val connection = url.openConnection() as HttpURLConnection
            line = connection
            try {
                connection.instanceFollowRedirects = false
                connection.useCaches = false
                connection.connectTimeout = 15_000
                connection.readTimeout = 30_000
                connection.setRequestProperty("User-Agent", "tmux-harness")
                if (mark != null) connection.setRequestProperty("If-None-Match", mark)
                when (val code = connection.responseCode) {
                    200, 304 -> return read(connection)
                    301, 302, 303, 307, 308 -> url = URL(url, connection.getHeaderField("Location") ?: throw Problem(context.getString(R.string.update_strange)))
                    403, 429 -> throw Problem(context.getString(R.string.update_enough, again(context, connection)), passes = true)
                    else -> throw Problem(context.getString(R.string.update_answer, code), passes = code >= 500)
                }
            } finally {
                line = null
                connection.disconnect()
            }
        }
        throw Problem(context.getString(R.string.update_strange))
    }

    /** When GitHub answers again. */
    private fun again(context: Context, answer: HttpURLConnection): String {
        val at = answer.getHeaderField("X-RateLimit-Reset")?.toLongOrNull()?.times(1000) ?: (System.currentTimeMillis() + TimeUnit.HOURS.toMillis(1))
        return DateFormat.getTimeFormat(context).format(Date(at))
    }

    /** The file, in the app's own storage, and its checksum, which is that of the release. */
    private fun load(context: Context): Pair<File, String> {
        show(context, Now(Step.LOADING))
        val sum = Update.sum(fetch(context, source.sums, read = ::text)) ?: throw Problem(context.getString(R.string.update_strange))
        val file = File(folder(context).apply { mkdirs() }, "app.apk")
        val digest = MessageDigest.getInstance("SHA-256")
        fetch(context, source.apk) { answer ->
            val size = answer.contentLengthLong
            if (size > LARGEST) throw Problem(context.getString(R.string.update_strange))
            // Android needs room for a copy of its own, and for what it makes of it
            val storage = context.getSystemService(StorageManager::class.java)
            if (storage.getAllocatableBytes(storage.getUuidForPath(file.parentFile!!)) < maxOf(size, 0) * 4 + SPARE) throw Problem(context.getString(R.string.update_full))
            show(context, Now(Step.LOADING, 0, size))
            var done = 0L
            var shown = 0L
            DigestInputStream(answer.inputStream, digest).use { from ->
                file.outputStream().use { to ->
                    // Android may have to clear what other apps keep for later
                    if (size > 0) storage.allocateBytes(to.fd, size)
                    val part = ByteArray(32 * 1024)
                    while (true) {
                        val n = from.read(part)
                        if (n < 0) break
                        step()
                        done += n
                        if (done > LARGEST) throw Problem(context.getString(R.string.update_strange))
                        to.write(part, 0, n)
                        if (SystemClock.elapsedRealtime() - shown < 100) continue
                        shown = SystemClock.elapsedRealtime()
                        show(context, Now(Step.LOADING, done, size))
                    }
                    to.fd.sync()
                }
            }
            step()
            if (size >= 0 && done != size) throw Problem(context.getString(R.string.update_cut))
        }
        if (hex(digest) != sum) throw Problem(context.getString(R.string.update_damaged))
        return file to sum
    }

    private fun folder(context: Context) = File(context.noBackupFilesDir, "update")

    // --- what is in an APK

    private fun installed(context: Context): Update.Facts =
        facts(context.packageManager.getPackageInfo(context.packageName, PackageManager.GET_SIGNING_CERTIFICATES))

    /** Null: Android cannot read it, or its signature does not hold. */
    private fun facts(context: Context, file: File): Update.Facts? =
        context.packageManager.getPackageArchiveInfo(file.path, PackageManager.GET_SIGNING_CERTIFICATES)?.let(::facts)

    private fun facts(info: PackageInfo) = Update.Facts(
        info.packageName,
        info.signingInfo?.apkContentsSigners.orEmpty().map { hex(MessageDigest.getInstance("SHA-256").apply { update(it.toByteArray()) }) }.toSet(),
        info.longVersionCode,
    )

    private fun hex(digest: MessageDigest) = digest.digest().joinToString("") { "%02x".format(it) }

    // --- installing

    /** Nothing is open in the app that would be lost. */
    private fun wantsNothing(context: Context) {
        val answer = CompletableFuture<Boolean>()
        main.post { MainActivity.idle(answer::complete) }
        val problem = try {
            if (answer.get(3, TimeUnit.SECONDS)) return
            R.string.update_busy
        } catch (_: TimeoutException) {
            // An older page does not know the question
            R.string.update_mute
        }
        throw Problem(context.getString(problem), passes = true)
    }

    private fun put(context: Context, file: File, sum: String, alone: Boolean) {
        show(context, Now(Step.INSTALLING))
        val shell = Shell.wait(context)
        // Exactly the bytes that were checked, whatever happened to the file since
        val digest = MessageDigest.getInstance("SHA-256")
        val from = DigestInputStream(file.inputStream(), digest)
        val ready = {
            if (hex(digest) != sum) throw Problem(context.getString(R.string.update_damaged))
            step()
            wantsNothing(context)
            // Android's own installer opens nothing again
            Kept(context).leave(MainActivity.lastUrl, shell == Shell.State.READY && LockedActivity.shown)
        }
        try {
            if (shell == Shell.State.READY) Shell.install(context, from, file.length(), installer(context), LockedActivity.shown) {
                ready()
                true
            }
            else if (!alone) return ask(context, from, file.length(), ready)
        } catch (e: Problem) {
            throw e
        } catch (e: Cancelled) {
            throw e
        } catch (e: IOException) {
            throw Problem(context.getString(R.string.update_refused, e.message.orEmpty().lineSequence().first().take(300)))
        }
        // Android ends the app any moment now, which has to know then where it was
        Thread.sleep(10_000)
    }

    /** Who installed it: F-Droid goes on updating by itself only what it is recorded for. */
    private fun installer(context: Context): String? = with(context.packageManager) {
        if (Build.VERSION.SDK_INT >= 30) getInstallSourceInfo(context.packageName).installingPackageName
        else @Suppress("DEPRECATION") getInstallerPackageName(context.packageName)
    }

    /** The session with which Android asks the user. */
    @Volatile private var asked: Int? = null

    val asks get() = asked != null

    /** [ask] came to nothing. */
    private fun over(context: Context, problem: String?) {
        asked = null
        question = null
        Kept(context).stay()
        show(context, Now(problem = problem))
        if (problem != null) failed(context, problem, false)
    }

    /** Android's own installer, which asks. */
    @SuppressLint("RequestInstallPackagesPolicy")
    private fun ask(context: Context, from: InputStream, size: Long, ready: () -> Unit) {
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setAppPackageName(context.packageName)
        params.setSize(size)
        val id = installer.createSession(params)
        try {
            installer.openSession(id).use { session ->
                session.openWrite("base", 0, size).use { to ->
                    from.use { it.copyTo(to) }
                    session.fsync(to)
                }
                ready()
                asked = id
                val answer = Intent(context, Installed::class.java)
                // Android writes its answer into it
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
                session.commit(PendingIntent.getBroadcast(context, 0, answer, flags).intentSender)
            }
        } catch (e: IOException) {
            asked = null
            installer.abandonSession(id)
            throw e
        }
    }

    /** What came of [ask]. A success ends the app before it hears of it. */
    class Installed : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
                PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                    question = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_INTENT, Intent::class.java)
                    show(context, now)
                }

                PackageInstaller.STATUS_SUCCESS -> asked = null
                PackageInstaller.STATUS_FAILURE_ABORTED -> if (asked != null) over(context, null)
                else -> over(context, context.getString(R.string.update_refused, intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE).orEmpty().take(300)))
            }
        }
    }

    // --- by itself

    /** As the settings are now. */
    fun plan(context: Context) {
        val jobs = context.getSystemService(JobScheduler::class.java)
        val settings = Settings(context)
        if (!possible(context) || !settings.updateCheck) {
            jobs.cancel(LOOK)
            jobs.cancel(PUT)
            return
        }
        if (!settings.updateInstall) jobs.cancel(PUT)
        // Planned again it would begin its time anew, with each start of the app
        if (jobs.getPendingJob(LOOK) != null) return
        jobs.schedule(job(context, LOOK).setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setPeriodic(TimeUnit.HOURS.toMillis(12)).setPersisted(true).build())
    }

    /** One that did not work comes again after a while: right after an update, say, Android may not let it to the network yet. */
    private fun job(context: Context, id: Int) = JobInfo.Builder(id, ComponentName(context, Job::class.java))
        .setBackoffCriteria(TimeUnit.MINUTES.toMillis(15), JobInfo.BACKOFF_POLICY_LINEAR)

    class Job : JobService() {
        override fun onStartJob(params: JobParameters): Boolean {
            val settings = Settings(this)
            if (!possible(this) || !settings.updateCheck) return false
            if (params.jobId == LOOK) check(this, alone = true) { fine ->
                if (fine && Kept(this).found != null) {
                    if (settings.updateInstall) getSystemService(JobScheduler::class.java).schedule(
                        job(this, PUT).setRequiredNetworkType(JobInfo.NETWORK_TYPE_UNMETERED).build(),
                    )
                    else offer(this)
                }
                jobFinished(params, !fine)
            }
            else {
                if (!settings.updateInstall || Kept(this).found == null) return false
                Thread { put(params) }.start()
            }
            return true
        }

        private fun put(params: JobParameters) {
            if (Shell.wait(this) != Shell.State.READY) {
                offer(this)
                return jobFinished(params, false)
            }
            // Not under somebody's eyes
            if (LockedActivity.shown) return jobFinished(params, true)
            install(this, alone = true) { fine -> jobFinished(params, !fine) }
        }

        override fun onStopJob(params: JobParameters): Boolean {
            cancel(this)
            return true
        }
    }

    /** This is the first moment of another version. */
    fun arrive(context: Context) {
        plan(context)
        val kept = Kept(context)
        if (!kept.arrived() || kept.shown) return
        note(context, context.getString(R.string.update_done, BuildConfig.VERSION_CODE), null, MainActivity::class.java)
        kept.told = null
    }

    // --- notifications

    private const val CHANNEL = "updates"
    private const val PROGRESS = 4
    const val WORDS = 5
    private var last = 0L

    /** Out of sight, what goes on is a notification. */
    private fun tell(context: Context) {
        val notes = Alerts.manager(context)
        val what = now
        if (LockedActivity.shown || what.step == null || what.step == Step.CHECKING) return notes.cancel(PROGRESS)
        if (!notes.areNotificationsEnabled()) return
        val between = SystemClock.elapsedRealtime() - last
        if (what.step == Step.LOADING && what.done in 1 until what.size && between < 500) return
        last = SystemClock.elapsedRealtime()
        channel(context)
        notes.notify(
            PROGRESS,
            Notification.Builder(context, CHANNEL).setSmallIcon(R.drawable.note).setColor(context.getColor(R.color.act))
                .setContentTitle(context.getString(what.step.text)).setContentText(amount(context, what))
                .setProgress(100, percent(what) ?: 0, percent(what) == null)
                .setOngoing(true).setOnlyAlertOnce(true).setContentIntent(to(context, UpdatesActivity::class.java))
                // Beside the clock only what somebody asked for
                .apply { if (!unasked && Settings(context).live) Live.promote(this, percent(what)?.let { "$it%" }) }.build(),
        )
    }

    /** And its end is another one, for what was tried by itself only once. */
    private fun failed(context: Context, problem: String, alone: Boolean) {
        val kept = Kept(context)
        if (LockedActivity.shown || alone && kept.told == problem) return
        kept.told = problem
        note(context, context.getString(R.string.update_failed), problem, UpdatesActivity::class.java)
    }

    /** The app was opened or left. */
    fun seen(context: Context) = tell(context)

    fun percent(what: Now): Int? = if (what.step == Step.LOADING && what.size > 0) (what.done * 100 / what.size).toInt() else null

    fun amount(context: Context, what: Now): String? = percent(what)?.let {
        context.getString(R.string.update_amount, it, Formatter.formatShortFileSize(context, what.done), Formatter.formatShortFileSize(context, what.size))
    }

    /** There is one, said once for each. */
    private fun offer(context: Context) {
        val kept = Kept(context)
        val found = kept.found ?: return
        if (kept.told == found.commit || LockedActivity.shown) return
        kept.told = found.commit
        note(context, context.getString(R.string.update_there, found.code), found.changes.joinToString("\n").ifEmpty { null }, UpdatesActivity::class.java)
    }

    private fun note(context: Context, title: String, text: String?, opens: Class<*>) {
        if (!Alerts.manager(context).areNotificationsEnabled()) return
        channel(context)
        Alerts.manager(context).notify(
            WORDS,
            Notification.Builder(context, CHANNEL).setSmallIcon(R.drawable.note).setColor(context.getColor(R.color.act))
                .setContentTitle(title).setContentText(text).setStyle(Notification.BigTextStyle().bigText(text))
                .setAutoCancel(true).setContentIntent(to(context, opens)).build(),
        )
    }

    private fun to(context: Context, where: Class<*>) =
        PendingIntent.getActivity(context, 0, Intent(context, where).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE)

    private fun channel(context: Context) = Alerts.manager(context).createNotificationChannel(
        NotificationChannel(CHANNEL, context.getString(R.string.updates), NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
    )

    private const val LOOK = 1
    private const val PUT = 2
    private const val LARGEST = 64L * 1024 * 1024
    private const val SPARE = 8L * 1024 * 1024
}
