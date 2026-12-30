package dev.pschmitt.tmuxharness.shell

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.drawable.Animatable
import android.os.SystemClock
import android.view.View
import android.view.animation.PathInterpolator
import android.widget.ImageView
import android.widget.TextView
import androidx.core.view.doOnPreDraw
import androidx.core.view.isInvisible
import androidx.core.view.isVisible

/**
 * What is over the page until that has drawn something: its colour, and the logo, which moves. One that is quick shows
 * no logo, only the colour. The drawables move on Android's own render thread, as the WebView keeps the main one busy
 * while it starts.
 */
internal class Loading(private val cover: View, private val words: () -> String) {
    private val mark: ImageView = cover.findViewById(R.id.shell_mark)
    private val line: TextView = cover.findViewById(R.id.shell_words)

    /** The page is still to come. */
    var on = false
        private set
    private var seen = true

    /** It is about to go. */
    private var ending = false

    /** When the logo came, as [SystemClock.uptimeMillis] has it; 0: it has not, or has been there for long. */
    private var since = 0L
    private var dressed: Context = cover.context
    private val moves get() = ValueAnimator.areAnimatorsEnabled()

    private val come = Runnable { draw(R.drawable.shell_loading) }
    private val tell = Runnable {
        say()
        line.alpha = 0f
        line.isVisible = true
        line.animate().alpha(1f).setDuration(250).start()
    }
    private val over = Runnable { leave() }

    /** The page is on its way in. */
    fun begin() {
        if (on) {
            if (ending) cover.removeCallbacks(over)
            ending = false
            return
        }
        on = true
        since = 0
        cover.animate().cancel()
        mark.animate().cancel()
        cover.alpha = 1f
        mark.scaleX = 1f
        mark.scaleY = 1f
        mark.isInvisible = true
        line.isInvisible = true
        cover.isVisible = true
        if (seen) plan()
    }

    private fun plan() {
        cover.postDelayed(come, SOON)
        cover.postDelayed(tell, LONG)
    }

    /** Its colour, and whose resources to use: dark or light ones, as the page is. */
    fun dress(color: Int, own: Context) {
        cover.setBackgroundColor(color)
        dressed = own
        line.setTextColor(own.getColor(R.color.shell_quiet))
    }

    /** Android's splash screen, which has the same logo in the same place, is about to go: this takes over from it. */
    fun takeOver() {
        // One that began below it, unseen, is not what goes on
        if (on && !ending) draw(R.drawable.shell_waiting, 0)
    }

    private fun draw(what: Int, at: Long = SystemClock.uptimeMillis()) {
        cover.removeCallbacks(come)
        since = at
        val picture = dressed.getDrawable(if (moves) what else R.drawable.shell_mark)
        mark.setImageDrawable(picture)
        mark.isVisible = true
        (picture as? Animatable)?.start()
    }

    /** What is waited for has changed. */
    fun say() {
        line.text = words()
    }

    /**
     * The app is in front again. Android's render thread forgets what it moved in a window that was away, and only
     * takes something new once that window has been drawn.
     */
    fun resume() {
        if (!on || !seen) return
        cover.doOnPreDraw {
            cover.post { if (on && seen && !ending && mark.isVisible) draw(R.drawable.shell_waiting, since) }
        }
        cover.invalidate()
    }

    /** Somebody looks at it, or not: then nothing moves and no timer runs. */
    fun setVisible(now: Boolean) {
        if (seen == now) return
        seen = now
        if (!on) return
        if (!now) {
            if (ending) return drop()
            stop()
        } else {
            plan()
            // It was drawn before
            if (mark.isVisible) draw(R.drawable.shell_waiting, 0)
        }
    }

    private fun stop() {
        cover.removeCallbacks(come)
        cover.removeCallbacks(tell)
        cover.removeCallbacks(over)
        (mark.drawable as? Animatable)?.stop()
    }

    /** The page has drawn something. A logo that has only just come stays until it can be made out. */
    fun end() {
        if (!on || ending) return
        ending = true
        cover.removeCallbacks(come)
        cover.removeCallbacks(tell)
        val left = if (seen) left(since, SystemClock.uptimeMillis()) else 0
        if (left > 0) cover.postDelayed(over, left) else leave()
    }

    private fun leave() {
        on = false
        ending = false
        if (!seen || !moves) return gone()
        mark.animate().scaleX(1.08f).scaleY(1.08f).setDuration(EASE).setInterpolator(OUT)
        cover.animate().alpha(0f).setDuration(EASE).setInterpolator(OUT).withEndAction { if (!on) gone() }
    }

    /** Something else is there in its place, at once. */
    fun drop() {
        if (!on && !cover.isVisible) return
        on = false
        ending = false
        cover.animate().cancel()
        mark.animate().cancel()
        gone()
    }

    private fun gone() {
        stop()
        cover.isVisible = false
        mark.setImageDrawable(null)
    }

    companion object {
        /** Quicker than this, and nobody waited. */
        const val SOON = 150L

        /** From here on it says what it waits for. */
        const val LONG = 3000L
        private const val READABLE = 400L
        private const val EASE = 220L
        private val OUT = PathInterpolator(0.2f, 0f, 0f, 1f)

        /** How long a logo that came at [since] has to stay on. */
        fun left(since: Long, now: Long): Long = if (since == 0L) 0 else (since + READABLE - now).coerceIn(0, READABLE)
    }
}
