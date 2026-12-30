package dev.pschmitt.tmuxharness

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.net.toUri
import dev.pschmitt.tmuxharness.shell.SignIn

/** Addresses in the app: `dev.pschmitt.tmuxharness:/s/ID` opens a conversation, `…:/new` the dialog for a new one. They only open something. */
object Links {
    fun open(context: Context, id: String?): Intent = to(context, if (id == null) null else "s/${Uri.encode(id)}")

    fun new(context: Context): Intent = to(context, "new")

    private fun to(context: Context, path: String?) = Intent(context, MainActivity::class.java)
        .setAction(if (path == null) Intent.ACTION_MAIN else Intent.ACTION_VIEW)
        .setData(path?.let { "${SignIn.Client.TMUX_HARNESS.scheme}:/$it".toUri() })
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    sealed interface Place

    data class Talk(val id: String) : Place

    data object New : Place

    /** The conversation that is open in the page at this address. */
    fun talkIn(page: String?): String? = page?.substringAfter("/#/s/", "")?.substringBefore('/')?.takeIf { it.isNotEmpty() }?.let(Uri::decode)

    fun placeOf(url: String?): Place? {
        val path = url?.takeIf { it.startsWith("${SignIn.Client.TMUX_HARNESS.scheme}:/") }?.removePrefix("${SignIn.Client.TMUX_HARNESS.scheme}:/") ?: return null
        if (path == "new") return New
        if (!path.startsWith("s/")) return null
        return Uri.decode(path.removePrefix("s/"))?.takeIf { it.length in 1..300 && it.none(Char::isISOControl) }?.let(::Talk)
    }
}
