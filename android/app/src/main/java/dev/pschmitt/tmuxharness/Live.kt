package dev.pschmitt.tmuxharness

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.os.Build
import android.os.Bundle
import android.provider.Settings.EXTRA_APP_PACKAGE
import androidx.core.graphics.createBitmap
import androidx.core.graphics.toColorInt

/**
 * The one notification of agents at work: silent, and since Android 16 also beside the clock and on top of the lock
 * screen (a "Live Update"). When an agent needs somebody or is done, its own notification of that takes over.
 */
object Live {
    private const val ID = 6
    private const val CHANNEL = "live"

    /** It goes by itself if the app cannot take it away any more; [Watch] renews it before that. */
    private const val LASTS = 25 * 60_000L

    /** What it shows. [lost]: there is no connection, so nobody knows how it goes on. [chip]: beside the clock. */
    data class Card(val rows: List<Row>, val lost: Boolean, val chip: Boolean, val locked: Boolean, val stops: Boolean) {
        /** Whether somebody has to be told at once, or only of how far it is. */
        fun continues(before: Card?) = before != null && copy(rows = emptyList()) == before.copy(rows = emptyList()) &&
            rows.map { Triple(it.id, it.start, it.works) } == before.rows.map { Triple(it.id, it.start, it.works) }
    }

    /** Android keeps what is of low importance off the lock screen, so this is of the usual one, without its sound. */
    fun channel(context: Context) = Alerts.manager(context).createNotificationChannel(
        NotificationChannel(CHANNEL, context.getString(R.string.channel_live), NotificationManager.IMPORTANCE_DEFAULT).apply {
            setShowBadge(false)
            setSound(null, null)
            enableVibration(false)
            enableLights(false)
        },
    )

    fun off(context: Context) = with(Alerts.manager(context)) {
        cancel(ID)
        deleteNotificationChannel(CHANNEL)
    }

    fun over(context: Context) = Alerts.manager(context).cancel(ID)

    fun show(context: Context, card: Card) = Alerts.manager(context).notify(ID, note(context, card))

    private fun note(context: Context, card: Card): Notification {
        val lead = card.rows.first()
        val one = card.rows.size == 1
        val plain = context.resources.getQuantityString(R.plurals.at_work, card.rows.size, card.rows.size)
        val note = basic(context, card, plain)
            .setContentIntent(Alerts.open(context, lead.id.takeIf { one }))
            .setDeleteIntent(putAway(context, card))
            .setTimeoutAfter(LASTS)
            // A locked phone says that somebody works, and not on what
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setPublicVersion(basic(context, card, plain).build())
        if (card.locked) return note.setContentText(context.getString(if (card.lost) R.string.live_lost else R.string.locked)).build()
        if (!one) {
            val lines = card.rows.take(5).map { row -> listOfNotNull(row.title, row.work.step, row.work.progress?.short).joinToString(" · ") }
            val text = if (card.lost) context.getString(R.string.live_lost) else lines.joinToString("\n")
            return note.setContentText(text.substringBefore('\n')).setStyle(Notification.BigTextStyle().bigText(text)).build()
        }
        note.setContentTitle(lead.title)
            .setContentText(if (card.lost) context.getString(R.string.live_lost) else lead.work.step ?: context.getString(R.string.working))
            .setSubText(listOfNotNull(lead.work.progress?.takeUnless { card.lost }?.let { words(context, it) }, lead.work.name).joinToString(" · "))
            .setLargeIcon(badge(context, lead.work))
        color(lead.work)?.let(note::setColor)
        if (card.stops && lead.works && !card.lost) note.addAction(Alerts.stop(context, lead))
        return note.build()
    }

    /** All that is on it without a name. */
    private fun basic(context: Context, card: Card, title: String): Notification.Builder {
        val lead = card.rows.first()
        val one = card.rows.size == 1
        val note = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.note)
            .setColor(context.getColor(R.color.act))
            .setContentTitle(title)
            .setCategory(Notification.CATEGORY_PROGRESS)
            .setOnlyAlertOnce(true)
            // Before Android 14 that would mean that nobody can put it away
            .setOngoing(Build.VERSION.SDK_INT >= 34)
            // Else Android puts it and those of the conversations into one
            .setGroup("live")
        val now = System.currentTimeMillis()
        val start = lead.start * 1000
        // Android counts on by itself: for that nothing has to be posted
        if (one && start > 0 && !card.lost) note.setWhen(start.coerceAtMost(now)).setUsesChronometer(true).setShowWhen(true) else note.setShowWhen(false)
        if (one && !card.lost) bar(context, note, lead.work)
        val chip = when {
            card.lost -> null
            one -> lead.work.progress?.short ?: context.getString(R.string.working)
            else -> context.resources.getQuantityString(R.plurals.live_several, card.rows.size, card.rows.size)
        }
        if (card.chip) promote(note, chip)
        return note
    }

    private fun bar(context: Context, note: Notification.Builder, work: Work) {
        val progress = work.progress
        if (Build.VERSION.SDK_INT < 36) {
            note.setProgress(progress?.of ?: 0, progress?.done ?: 0, progress == null)
            return
        }
        val style = Notification.ProgressStyle()
        if (progress == null) {
            note.setStyle(style.setProgressIndeterminate(true))
            return
        }
        val color = color(work) ?: context.getColor(R.color.act)
        // One piece for each step, as long as they can be told apart
        val pieces = if (progress.what == Progress.What.PERCENT || progress.of > 12) 1 else progress.of
        repeat(pieces) { style.addProgressSegment(Notification.ProgressStyle.Segment(progress.of * 10 / pieces).setColor(color)) }
        note.setStyle(style.setProgress(progress.done * 10))
    }

    /** Asks for the place beside the clock, with [text] there. What it asks with has a name in newer SDKs only. */
    fun promote(note: Notification.Builder, text: String?) {
        if (Build.VERSION.SDK_INT < 36) return
        if (text != null) note.setShortCriticalText(text)
        note.setOngoing(true).addExtras(Bundle().apply { putBoolean("android.requestPromotedOngoing", true) })
    }

    /** Null: this Android has no such place. */
    fun allowed(context: Context): Boolean? = if (Build.VERSION.SDK_INT < 36) null else Alerts.manager(context).canPostPromotedNotifications()

    /** Android's page on which the user allows it. Not every phone has one. */
    fun page(context: Context): Intent = Intent("android.settings.APP_NOTIFICATION_PROMOTION_SETTINGS").putExtra(EXTRA_APP_PACKAGE, context.packageName)

    private fun words(context: Context, progress: Progress): String = when (progress.what) {
        Progress.What.PERCENT -> progress.short
        Progress.What.STEPS -> context.resources.getQuantityString(R.plurals.live_steps, progress.of, progress.done, progress.of)
        Progress.What.AGENTS -> context.resources.getQuantityString(R.plurals.live_agents, progress.of, progress.done, progress.of)
    }

    private fun putAway(context: Context, card: Card): PendingIntent = PendingIntent.getBroadcast(
        context,
        0,
        Intent(context, Starts::class.java).setAction(Watch.PUT_AWAY).putExtra("ids", card.rows.map(Row::id).toTypedArray()),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private fun color(work: Work): Int? = try {
        (work.color ?: when (work.agent) {
            "claude" -> "#d97757"
            "agy" -> "#4285f4"
            else -> null
        })?.toColorInt()
    } catch (_: IllegalArgumentException) {
        null
    }

    private var drawn: Pair<Any, Bitmap>? = null

    /** The agent's logo in its colour, on the dark ground of the app's own. */
    private fun badge(context: Context, work: Work): Bitmap {
        val key = work.agent to color(work)
        drawn?.takeIf { it.first == key }?.let { return it.second }
        val size = (48 * context.resources.displayMetrics.density).toInt()
        val bitmap = createBitmap(size, size)
        val canvas = Canvas(bitmap)
        canvas.drawCircle(size / 2f, size / 2f, size / 2f, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = context.getColor(R.color.tile) })
        val logo = when (work.agent) {
            "claude" -> R.drawable.agent_claude
            "codex" -> R.drawable.agent_codex
            "opencode" -> R.drawable.agent_opencode
            "agy" -> R.drawable.agent_agy
            else -> R.drawable.agent_agent
        }
        context.getDrawable(logo)?.mutate()?.apply {
            setTint(color(work) ?: "#e6ebf4".toColorInt())
            setBounds(size / 4, size / 4, size - size / 4, size - size / 4)
            draw(canvas)
        }
        drawn = key to bitmap
        return bitmap
    }
}
