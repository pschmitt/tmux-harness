package dev.pschmitt.tmuxharness

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.view.View
import android.widget.RemoteViews

/** Who needs you and who works, on the home screen. It hears that over the connection for notifications and has none of its own. */
class Widget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        manager.updateAppWidget(ids, views(context, last))
    }

    companion object {
        private var last: List<Talk>? = null
        private var drawn: List<Any>? = null
        private val order = listOf("waiting", "error", "working", "done")

        /** Null: nobody tells. */
        fun draw(context: Context, talks: List<Talk>?) {
            last = talks
            val manager = AppWidgetManager.getInstance(context) ?: return
            val ids = manager.getAppWidgetIds(ComponentName(context, Widget::class.java))
            if (ids.isEmpty()) return
            // Most news changes nothing of what is on it
            val now = listOf(Settings(context).lock, talks == null) + shown(talks).map { listOf(it.id, it.title, it.state) } + ids.toList()
            if (now == drawn) return
            drawn = now
            manager.updateAppWidget(ids, views(context, talks))
        }

        fun again(context: Context) = draw(context, last)

        private fun shown(talks: List<Talk>?) = talks.orEmpty().filter { it.state in order }.sortedBy { order.indexOf(it.state) }.take(6)

        private fun views(context: Context, talks: List<Talk>?): RemoteViews {
            val views = RemoteViews(context.packageName, R.layout.widget)
            views.removeAllViews(R.id.rows)
            views.setOnClickPendingIntent(R.id.widget, Alerts.open(context, null))
            views.setOnClickPendingIntent(
                R.id.add,
                PendingIntent.getActivity(context, 1, Links.new(context), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT),
            )
            val rows = shown(talks)
            val locked = Settings(context).lock
            val words = when {
                locked -> R.string.widget_locked
                talks == null -> if (Alerts.on(context)) R.string.asking else R.string.widget_off
                rows.isEmpty() -> R.string.widget_quiet
                else -> 0
            }
            views.setViewVisibility(R.id.words, if (words == 0) View.GONE else View.VISIBLE)
            if (words != 0) views.setTextViewText(R.id.words, context.getString(words))
            if (locked) return views
            for (talk in rows) {
                val row = RemoteViews(context.packageName, R.layout.widget_row)
                row.setTextViewText(R.id.title, talk.title)
                val (state, color) = when (talk.state) {
                    "waiting" -> R.string.needs_you to R.color.waiting
                    "error" -> R.string.failed to R.color.failed
                    "working" -> R.string.working to R.color.working
                    else -> R.string.done to R.color.done
                }
                row.setTextViewText(R.id.state, context.getString(state))
                row.setTextColor(R.id.state, context.getColor(color))
                row.setInt(R.id.dot, "setColorFilter", context.getColor(color))
                row.setOnClickPendingIntent(R.id.row, Alerts.open(context, talk.id))
                views.addView(R.id.rows, row)
            }
            return views
        }
    }
}
