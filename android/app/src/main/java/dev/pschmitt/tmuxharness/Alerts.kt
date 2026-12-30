package dev.pschmitt.tmuxharness

import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import dev.pschmitt.tmuxharness.shell.Server
import java.io.IOException
import java.util.concurrent.Executors

/** Notifications of agents that need somebody or are done, also while the app is closed. Off, they leave nothing behind. */
object Alerts {
    const val LINE = 1
    private const val TALK = 2
    private const val ENDED = 3
    private val worker = Executors.newSingleThreadExecutor()

    fun on(context: Context) = Token(context).there

    /** Gets a token and begins. From a thread that may wait; the user has allowed notifications before. */
    fun begin(context: Context, server: Server) {
        val token = Token(context)
        if (!token.there) token.write(Token.get(server))
        channels(context)
        Watch.start(context)
    }

    /** Ends it here at once, and the token at the gateway as soon as that answers. */
    fun off(context: Context) {
        val app = context.applicationContext
        val token = Token(app)
        val server = Settings(app).server
        val ended = token.read()
        token.forget()
        app.stopService(Intent(app, Watch::class.java))
        Known(app).clear()
        with(manager(app)) {
            cancelAll()
            notificationChannels.forEach { deleteNotificationChannel(it.id) }
        }
        Widget.draw(app, null)
        if (server == null || ended == null) return
        worker.execute {
            try {
                Token.end(server, ended)
            } catch (_: IOException) {
                // It ends by itself when it is not used, and can be ended in the page
            }
        }
    }

    fun manager(context: Context): NotificationManager = context.getSystemService(NotificationManager::class.java)

    fun channels(context: Context) {
        manager(context).createNotificationChannels(
            listOf(
                channel(context, "asks", R.string.channel_asks, NotificationManager.IMPORTANCE_HIGH),
                channel(context, "done", R.string.channel_done, NotificationManager.IMPORTANCE_DEFAULT),
                channel(context, "line", R.string.channel_line, NotificationManager.IMPORTANCE_MIN).apply { setShowBadge(false) },
            ),
        )
        if (Settings(context).live) Live.channel(context)
    }

    private fun channel(context: Context, id: String, name: Int, importance: Int) = NotificationChannel(id, context.getString(name), importance)

    /** What Android wants to see of something that goes on all the time. */
    fun line(context: Context): Notification = Notification.Builder(context, "line")
        .setSmallIcon(R.drawable.note)
        .setContentTitle(context.getString(R.string.listening))
        .setContentIntent(open(context, null))
        .setOngoing(true)
        // Else Android puts it and the ones that matter into one
        .setGroup("line")
        .setShowWhen(false)
        .setVisibility(Notification.VISIBILITY_SECRET)
        .build()

    /** [again]: with other words, and without a sound. [chip]: beside the clock, where [Live] was. */
    fun tell(context: Context, talk: Talk, again: Boolean = false, chip: Boolean = false) {
        val settings = Settings(context)
        val asks = talk.asks
        val plain = context.getString(if (talk.state == "error") R.string.failed else if (asks) R.string.needs_you else R.string.done)
        // Behind the app's lock are the names and words here as well
        val text = if (settings.lock) context.getString(R.string.locked)
        else (if (talk.state == "waiting") talk.dialog?.text else talk.said)?.ifBlank { null } ?: plain
        val note = Notification.Builder(context, if (asks) "asks" else "done")
            .setSmallIcon(R.drawable.note)
            .setColor(context.getColor(R.color.act))
            .setContentTitle(if (settings.lock) plain else talk.title)
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setCategory(if (asks) Notification.CATEGORY_MESSAGE else Notification.CATEGORY_STATUS)
            .setContentIntent(open(context, talk.id))
            .setAutoCancel(true)
            .setOnlyAlertOnce(again)
            // A locked phone says that there is something, and not what
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setPublicVersion(
                Notification.Builder(context, if (asks) "asks" else "done").setSmallIcon(R.drawable.note).setColor(context.getColor(R.color.act)).setContentTitle(plain).build(),
            )
        if (settings.answers && !settings.lock) {
            val question = talk.dialog?.takeIf { talk.state == "waiting" }
            if (question?.id != null && question.allow != null && question.deny != null) {
                note.addAction(verdict(context, talk, question.id, R.string.allow, question.allow))
                note.addAction(verdict(context, talk, question.id, R.string.deny, question.deny))
            }
            if (talk.state == "done") note.addAction(reply(context, talk))
        }
        if (chip) Live.promote(note, context.getString(R.string.live_asks))
        manager(context).notify(talk.id, TALK, note.build())
    }

    /** Nobody has put it away yet. */
    fun shows(context: Context, id: String) = manager(context).activeNotifications.any { it.tag == id && it.id == TALK }

    /** Those there are tell too much once the app is locked. */
    fun hide(context: Context) = with(manager(context)) {
        activeNotifications.filter { it.id == TALK }.forEach { cancel(it.tag, TALK) }
    }

    fun over(context: Context, id: String) = manager(context).cancel(id, TALK)

    /** What was pressed in the notification did not get there. */
    fun failed(context: Context, id: String, title: String, text: String) = manager(context).notify(
        id,
        TALK,
        Notification.Builder(context, "asks").setSmallIcon(R.drawable.note).setContentTitle(title).setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text)).setContentIntent(open(context, id)).setAutoCancel(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE).setOnlyAlertOnce(true).build(),
    )

    fun ended(context: Context) {
        channels(context)
        val text = context.getString(R.string.ended_how)
        manager(context).notify(
            ENDED,
            Notification.Builder(context, "done").setSmallIcon(R.drawable.note).setContentTitle(context.getString(R.string.ended)).setContentText(text)
                .setStyle(Notification.BigTextStyle().bigText(text)).setAutoCancel(true)
                .setContentIntent(activity(context, Intent(context, OptionsActivity::class.java))).build(),
        )
    }

    /** Opens the app, at this conversation. */
    fun open(context: Context, id: String?): PendingIntent = activity(context, Links.open(context, id))

    private fun activity(context: Context, intent: Intent): PendingIntent =
        PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    /** For this very question only: the gateway and the daemon refuse it once that is over. */
    private fun verdict(context: Context, talk: Talk, dialog: String, name: Int, action: String): Notification.Action {
        val intent = Intent(context, Watch::class.java).setAction(Watch.RESPOND).setData(Uri.fromParts("respond", "${talk.id} $dialog $action", null))
            .putExtra("id", talk.id).putExtra("title", talk.title).putExtra("dialog", dialog).putExtra("action", action)
        val pending = PendingIntent.getForegroundService(context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        return unlocked(Notification.Action.Builder(null, context.getString(name), pending))
    }

    /** For this very turn only: [Watch] refuses it once that is over. */
    fun stop(context: Context, row: Row): Notification.Action {
        val intent = Intent(context, Watch::class.java).setAction(Watch.STOP).setData(Uri.fromParts("stop", "${row.id} ${row.start}", null))
            .putExtra("id", row.id).putExtra("title", row.title).putExtra("start", row.start)
        val pending = PendingIntent.getForegroundService(context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        return unlocked(Notification.Action.Builder(null, context.getString(R.string.stop), pending))
    }

    private fun reply(context: Context, talk: Talk): Notification.Action {
        val intent = Intent(context, Watch::class.java).setAction(Watch.REPLY).setData(Uri.fromParts("reply", talk.id, null))
            .putExtra("id", talk.id).putExtra("title", talk.title)
        // Android puts the text into it
        val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
        val pending = PendingIntent.getForegroundService(context, 0, intent, mutable or PendingIntent.FLAG_UPDATE_CURRENT)
        val words = RemoteInput.Builder(Watch.WORDS).setLabel(context.getString(R.string.next_prompt)).build()
        return unlocked(Notification.Action.Builder(null, context.getString(R.string.reply), pending).addRemoteInput(words).setAllowGeneratedReplies(false))
    }

    /** Whoever finds the phone must not answer an agent: Android asks for the lock first. Before Android 12 [mayAnswer] looks. */
    private fun unlocked(action: Notification.Action.Builder): Notification.Action {
        if (Build.VERSION.SDK_INT >= 31) action.setAuthenticationRequired(true)
        return action.build()
    }

    fun mayAnswer(context: Context): Boolean {
        val settings = Settings(context)
        return settings.answers && !settings.lock && !context.getSystemService(KeyguardManager::class.java).isDeviceLocked
    }
}
