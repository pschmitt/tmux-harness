package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Rect
import android.util.AttributeSet
import android.view.ActionMode
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.webkit.WebView
import androidx.core.view.ViewCompat

/** A WebView whose menu for selected text has Quote, and that keeps a part of the left edge for the page. */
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

    override fun startActionMode(callback: ActionMode.Callback, type: Int): ActionMode? =
        super.startActionMode(WithQuote(callback), type)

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
