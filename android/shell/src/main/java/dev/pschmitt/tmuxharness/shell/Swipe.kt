package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import kotlin.math.abs

/** A finger on [on] takes [what] along: sideways to the one [beside] it, down [away]. Far or fast is enough. */
class Swipe(on: View, private val what: List<View>, private val beside: (by: Int) -> Boolean, private val away: () -> Unit) {
    private enum class Way { NONE, SIDE, DOWN }

    private val slop = ViewConfiguration.get(on.context).scaledTouchSlop
    private val fast = ViewConfiguration.get(on.context).scaledMinimumFlingVelocity * 4f
    private var way = Way.NONE
    private var x = 0f
    private var y = 0f
    private var speed: VelocityTracker? = null

    init {
        @SuppressLint("ClickableViewAccessibility")
        on.setOnTouchListener { view, event -> touch(view, event) }
    }

    private fun touch(view: View, event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            speed?.recycle()
            speed = VelocityTracker.obtain()
            way = Way.NONE
            x = event.x
            y = event.y
        }
        speed?.addMovement(event)
        val right = event.x - x
        val down = event.y - y
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP -> {
                if (way == Way.NONE && maxOf(abs(right), abs(down)) > slop) way = if (abs(right) > abs(down)) Way.SIDE else Way.DOWN
                for (one in what) {
                    one.translationX = if (way == Way.SIDE) right else 0f
                    one.translationY = if (way == Way.DOWN) maxOf(0f, down) else 0f
                }
            }
        }
        if (event.actionMasked == MotionEvent.ACTION_UP) end(view, right, down)
        if (event.actionMasked == MotionEvent.ACTION_CANCEL) back()
        return true
    }

    private fun end(view: View, right: Float, down: Float) {
        val (across, along) = speed?.run {
            computeCurrentVelocity(1000)
            xVelocity to yVelocity
        } ?: (0f to 0f)
        speed?.recycle()
        speed = null
        when {
            // Back where it came from means that it is not wanted
            way == Way.SIDE && far(right, across, view.width) && beside(if (right < 0) 1 else -1) -> {
                val from = if (right < 0) view.width else -view.width
                for (one in what) {
                    one.translationX = from / 3f
                    one.alpha = 0f
                }
                back()
            }

            way == Way.DOWN && down > 0 && far(down, along, view.height) -> {
                away()
                for (one in what) one.translationY = 0f
            }

            else -> back()
        }
    }

    private fun far(by: Float, speed: Float, of: Int) = if (abs(speed) > fast) speed * by > 0 else abs(by) > of / 5f

    private fun back() {
        for (one in what) one.animate().translationX(0f).translationY(0f).alpha(1f).setDuration(160).start()
    }
}
