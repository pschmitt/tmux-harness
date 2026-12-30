package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.content.Context
import android.util.AttributeSet
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import android.view.animation.PathInterpolator
import android.widget.LinearLayout
import androidx.core.view.isVisible
import kotlin.math.abs

/** A sheet that a finger pulls up to its [full] height, back to where it rests, and away. A list in it scrolls only when it is up. */
class Pull(context: Context, attrs: AttributeSet?) : LinearLayout(context, attrs) {
    /** How far below its own top it is, in pixels. */
    private var full = 0f
    private var rest = 0f

    /** Told how much of it is there, from 0 to 1. */
    var moved: (Float) -> Unit = {}
    var away: () -> Unit = {}

    private val fling = ViewConfiguration.get(context).scaledMinimumFlingVelocity * 8f
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private var speed: VelocityTracker? = null
    private var from = 0f
    private var last = 0f
    private var thrown = 0f
    private var leaving = false
    private var there = false

    init {
        // Not seen before it knows where to go
        translationY = 1e5f
    }

    /** Where it goes from now on; at first from below the screen. */
    fun room(full: Float, rest: Float) {
        if (there && full == this.full && rest == this.rest) return
        val up = there && translationY < this.rest - 1
        this.full = full
        this.rest = rest
        if (!there) translationY = height.toFloat()
        there = true
        tell()
        if (!leaving) slide(if (up) full else rest)
    }

    fun leave() {
        if (leaving) return
        leaving = true
        slide(height.toFloat())
    }

    private fun slide(to: Float) {
        animate().translationY(to).setDuration(if (to == translationY) 0 else TIME).setInterpolator(EASE)
            .setUpdateListener { tell() }
            .withEndAction {
                tell()
                if (leaving) away()
            }.start()
    }

    private fun tell() = moved(((height - translationY) / maxOf(1f, height - rest)).coerceIn(0f, 1f))

    /** By so much, as far as it can; what of that was done. */
    private fun move(by: Float): Float {
        val before = translationY
        translationY = (before + by).coerceIn(full, height.toFloat())
        tell()
        return translationY - before
    }

    private fun settle(speed: Float) {
        if (leaving) return
        val below = translationY > rest + 1
        when {
            speed > fling && translationY >= rest - 1 -> leave()
            speed > fling -> slide(rest)
            speed < -fling -> slide(if (below) rest else full)
            translationY > rest + (height - rest) * 0.35f -> leave()
            translationY < (full + rest) / 2 -> slide(full)
            else -> slide(rest)
        }
    }

    // --- a finger on what is not the list

    override fun onInterceptTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> begin(event)
            // From a button on, but not from the list, which tells by itself
            MotionEvent.ACTION_MOVE -> return !listed && abs(event.rawY - from) > slop
        }
        return false
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> begin(event)
            MotionEvent.ACTION_MOVE -> {
                follow(event)
                if (abs(event.rawY - from) > slop) move(event.rawY - last)
                last = event.rawY
            }

            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                follow(event)
                val at = speed?.run {
                    computeCurrentVelocity(1000)
                    yVelocity
                } ?: 0f
                speed?.recycle()
                speed = null
                if (abs(event.rawY - from) > slop || translationY != rest) settle(at)
            }
        }
        return true
    }

    private var listed = false

    private fun begin(event: MotionEvent) {
        from = event.rawY
        last = event.rawY
        listed = (0 until childCount).map(::getChildAt).any { it.isNestedScrollingEnabled && it.isVisible && event.y >= it.top && event.y < it.bottom }
        speed?.recycle()
        speed = VelocityTracker.obtain()
        follow(event)
    }

    /** On the screen: the sheet itself moves with the finger. */
    private fun follow(event: MotionEvent) {
        val there = MotionEvent.obtain(event)
        there.setLocation(event.rawX, event.rawY)
        speed?.addMovement(there)
        there.recycle()
    }

    // --- a finger on the list

    override fun onStartNestedScroll(child: View, target: View, axes: Int) = axes and SCROLL_AXIS_VERTICAL != 0 && !leaving

    override fun onNestedScrollAccepted(child: View, target: View, axes: Int) {
        super.onNestedScrollAccepted(child, target, axes)
        animate().cancel()
        thrown = 0f
    }

    override fun onNestedPreScroll(target: View, dx: Int, dy: Int, consumed: IntArray) {
        // Up: first the sheet. Down: back to its place if it was pulled below that, then the list
        if (dy > 0 && translationY > full) consumed[1] = -move(-dy.toFloat()).toInt()
    }

    override fun onNestedScroll(target: View, dxConsumed: Int, dyConsumed: Int, dxUnconsumed: Int, dyUnconsumed: Int) {
        if (dyUnconsumed < 0) move(-dyUnconsumed.toFloat())
    }

    override fun onNestedPreFling(target: View, velocityX: Float, velocityY: Float): Boolean {
        thrown = -velocityY
        return translationY > full
    }

    override fun onStopNestedScroll(child: View) {
        super.onStopNestedScroll(child)
        if (translationY != full && translationY != rest) settle(thrown)
    }

    private companion object {
        const val TIME = 260L
        val EASE = PathInterpolator(0.2f, 0.7f, 0.2f, 1f)
    }
}
