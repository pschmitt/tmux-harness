package dev.pschmitt.tmuxharness

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.drawable.Icon
import dev.pschmitt.tmuxharness.shell.Message

/** The latest conversations in the launcher's menu of the app, and as targets of their own when another app shares something. */
object Launcher {
    private const val SHARE = "dev.pschmitt.tmuxharness.SHARE"

    fun show(context: Context, talks: List<Message.Named>) {
        val settings = Settings(context)
        // Behind the app's lock are the names as well
        if (!settings.launcher || settings.lock) return clear(context)
        val shortcuts = context.getSystemService(ShortcutManager::class.java)
        val new = talks.take(minOf(4, shortcuts.maxShortcutCountPerActivity - 2)).mapIndexed { i, talk ->
            ShortcutInfo.Builder(context, talk.id)
                .setShortLabel(talk.title.take(40))
                .setLongLabel(talk.title.take(80))
                .setIcon(Icon.createWithResource(context, R.mipmap.talk))
                .setCategories(setOf(SHARE))
                .setRank(i)
                .setIntent(Links.open(context, talk.id))
                .build()
        }
        val same = shortcuts.dynamicShortcuts.sortedBy { it.rank }.map { it.id to it.longLabel?.toString() } == new.map { it.id to it.longLabel?.toString() }
        // Android allows a few changes a day only while the app is not in front
        if (!same && !shortcuts.isRateLimitingActive) shortcuts.dynamicShortcuts = new
    }

    fun clear(context: Context) = context.getSystemService(ShortcutManager::class.java).removeAllDynamicShortcuts()

    /** The conversation that was chosen in Android's own list of targets. */
    fun chosen(context: Context, intent: Intent): String? {
        val id = intent.getStringExtra(Intent.EXTRA_SHORTCUT_ID) ?: return null
        return id.takeIf { context.getSystemService(ShortcutManager::class.java).dynamicShortcuts.any { it.id == id } }
    }
}
