package dev.pschmitt.tmuxharness.shell

import android.content.Context
import androidx.core.content.edit

/** What the next start should know before the page is there. */
internal object Kept {
    private fun of(context: Context) = context.getSharedPreferences("tmux_harness_shell", Context.MODE_PRIVATE)

    /** The page's colours. */
    fun look(context: Context): Message.Look? = of(context).run {
        if (!contains("color")) return null
        Message.Look(getInt("color", 0), getBoolean("dark", true), if (contains("act")) getInt("act", 0) else null)
    }

    fun look(context: Context, now: Message.Look) = of(context).edit {
        putInt("color", now.color)
        putBoolean("dark", now.dark)
        if (now.act == null) remove("act") else putInt("act", now.act)
    }
}
