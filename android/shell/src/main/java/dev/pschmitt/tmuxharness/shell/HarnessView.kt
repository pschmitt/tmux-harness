package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Rect
import android.net.Uri
import android.os.Bundle
import android.util.AttributeSet
import android.view.ActionMode
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputContentInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.WebView
import androidx.core.view.ViewCompat

/**
 * A WebView whose menu for selected text has Quote, that keeps a part of the left edge for the page, and that takes
 * images from the keyboard and the clipboard for a prompt.
 */
@SuppressLint("ViewConstructor")
class HarnessView(context: Context, attributes: AttributeSet? = null) : WebView(context, attributes) {
    /** The page can quote what is selected. */
    var quotable = false
        set(on) {
            if (field == on) return
            field = on
            selecting?.invalidate()
        }
    var onQuote: () -> Unit = {}

    /** A swipe from the left edge is the page's, where Android allows that. */
    var edge = false
        set(on) {
            if (field == on) return
            field = on
            keepEdge()
        }
    private var selecting: ActionMode? = null

    /**
     * The page's word for the prompt that has the focus; null: what has it takes text only. Keyboards learn that when
     * they turn to a field, and WebView has them do so on a thread of its own, before or after the page tells of it.
     */
    @Volatile
    var takes: String? = null
        set(to) {
            field = to
            if ((to != null) != offered) context.getSystemService(InputMethodManager::class.java).restartInput(this)
        }

    /** What the keyboard was told last. */
    @Volatile
    private var offered = false

    /** Images for [takes]. Whoever gets them says when they were read: a keyboard lends them only so long. */
    var onImages: (to: String, images: List<Image>, read: () -> Unit) -> Unit = { _, _, read -> read() }

    class Image(val uri: Uri, val type: String)

    override fun startActionMode(callback: ActionMode.Callback, type: Int): ActionMode? =
        super.startActionMode(WithQuote(callback), type)

    /** A WebView offers keyboards nothing but text, unlike Chrome. */
    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val own = super.onCreateInputConnection(outAttrs)
        offered = own != null && takes != null
        if (own == null || !offered) return own
        outAttrs.contentMimeTypes = arrayOf("image/*", "image/png", "image/jpeg", "image/gif", "image/webp")
        return object : InputConnectionWrapper(own, false) {
            override fun commitContent(content: InputContentInfo, flags: Int, options: Bundle?) = commit(content, flags)
        }
    }

    private fun commit(content: InputContentInfo, flags: Int): Boolean {
        val to = takes ?: return false
        val type = imageIn(content.description) ?: return false
        if (!Shared.foreign(context, content.contentUri)) return false
        if (flags and InputConnection.INPUT_CONTENT_GRANT_READ_URI_PERMISSION != 0) {
            try {
                content.requestPermission()
            } catch (_: RuntimeException) {
                // The keyboard took it back, or never had it
                return false
            }
        }
        post { onImages(to, listOf(Image(content.contentUri, type)), content::releasePermission) }
        return true
    }

    /**
     * Paste in Android's menu: what the clipboard has of images, as they are. WebView would make a still PNG of each.
     * False: there are none, or there is text too, and then that is meant.
     */
    private fun pasteImages(): Boolean {
        val to = takes ?: return false
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        // Android tells the user of whoever reads more than the description
        val type = clipboard.primaryClipDescription?.let(::imageIn) ?: return false
        val clip = clipboard.primaryClip ?: return false
        val all = (0 until clip.itemCount).map(clip::getItemAt)
        if (all.any { !it.text.isNullOrBlank() }) return false
        val images = all.mapNotNull { it.uri }.filter { Shared.foreign(context, it) }
            .map { Image(it, context.contentResolver.getType(it) ?: type) }.filter { it.type.startsWith("image/") }
        if (images.isEmpty()) return false
        onImages(to, images) {}
        return true
    }

    private fun imageIn(what: ClipDescription) = (0 until what.mimeTypeCount).map(what::getMimeType).firstOrNull { it.startsWith("image/") }

    override fun onSizeChanged(width: Int, height: Int, before: Int, heightBefore: Int) {
        super.onSizeChanged(width, height, before, heightBefore)
        keepEdge()
    }

    /**
     * Android grants an app 200 dp of the height of an edge; everywhere else on it a swipe is Back. The part is
     * around the middle, where a thumb is.
     */
    private fun keepEdge() {
        val dp = resources.displayMetrics.density
        val high = (200 * dp).toInt()
        val top = ((height - high) / 2).coerceAtLeast(0)
        val part = if (edge) listOf(Rect(0, top, (40 * dp).toInt(), top + high)) else emptyList()
        ViewCompat.setSystemGestureExclusionRects(this, part)
    }

    private inner class WithQuote(private val own: ActionMode.Callback) : ActionMode.Callback2() {
        override fun onCreateActionMode(mode: ActionMode, menu: Menu): Boolean {
            val shown = own.onCreateActionMode(mode, menu)
            selecting = mode
            offer(menu)
            return shown
        }

        override fun onPrepareActionMode(mode: ActionMode, menu: Menu): Boolean {
            val changed = own.onPrepareActionMode(mode, menu)
            return offer(menu) || changed
        }

        /** First in the menu, before Copy: Android sorts those of the browser, which always show, before any other. */
        @SuppressLint("AlwaysShowAction")
        private fun offer(menu: Menu): Boolean {
            val there = menu.findItem(R.id.shell_quote)
            if (quotable == (there != null)) return false
            if (quotable) {
                menu.add(Menu.NONE, R.id.shell_quote, Menu.NONE, R.string.shell_quote).setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS)
            } else {
                menu.removeItem(R.id.shell_quote)
            }
            return true
        }

        override fun onActionItemClicked(mode: ActionMode, item: MenuItem): Boolean {
            if ((item.itemId == android.R.id.paste || item.itemId == android.R.id.pasteAsPlainText) && pasteImages()) {
                mode.finish()
                return true
            }
            if (item.itemId != R.id.shell_quote) return own.onActionItemClicked(mode, item)
            onQuote()
            // The page ends the selection when it has it: finishing here would take it away before
            postDelayed({ if (selecting === mode) mode.finish() }, 1000)
            return true
        }

        override fun onDestroyActionMode(mode: ActionMode) {
            if (selecting === mode) selecting = null
            own.onDestroyActionMode(mode)
        }

        override fun onGetContentRect(mode: ActionMode, view: View, rect: Rect) {
            if (own is ActionMode.Callback2) own.onGetContentRect(mode, view, rect) else super.onGetContentRect(mode, view, rect)
        }
    }
}
