package dev.pschmitt.tmuxharness

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.util.AttributeSet
import android.view.Gravity
import android.view.View
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.Switch
import android.widget.TextView
import androidx.core.content.withStyledAttributes
import androidx.core.view.children
import androidx.core.view.isVisible

private fun View.dp(n: Int) = (n * resources.displayMetrics.density).toInt()

/** One setting: its icon, its name, a note below it and perhaps a switch, all of which one press is for. */
@Suppress("UseSwitchCompatOrMaterialCode")
class Setting(context: Context, attrs: AttributeSet?) : LinearLayout(context, attrs) {
    private val title = TextView(context, null, 0, R.style.SettingTitle)
    private val words = TextView(context, null, 0, R.style.SettingNote)
    private var switch: Switch? = null

    var note: CharSequence?
        get() = words.text
        set(new) {
            words.text = new
            words.isVisible = !new.isNullOrEmpty()
        }

    var isChecked: Boolean
        get() = switch?.isChecked == true
        set(on) {
            switch?.isChecked = on
        }

    init {
        gravity = Gravity.CENTER_VERTICAL
        minimumHeight = dp(64)
        setPadding(dp(18), dp(12), dp(18), dp(12))
        val icon = ImageView(context).apply { imageTintList = ColorStateList.valueOf(context.getColor(R.color.act)) }
        addView(icon, LayoutParams(dp(24), dp(24)).apply { marginEnd = dp(18) })
        val both = LinearLayout(context).apply { orientation = VERTICAL }
        both.addView(title)
        both.addView(words)
        addView(both, LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f))
        context.withStyledAttributes(attrs, R.styleable.Setting) {
            icon.setImageDrawable(getDrawable(R.styleable.Setting_icon))
            title.text = getString(R.styleable.Setting_title)
            note = getString(R.styleable.Setting_note)
            if (getBoolean(R.styleable.Setting_switches, false)) {
                // The row takes the presses, and tells of its state
                switch = Switch(context).apply {
                    isClickable = false
                    isFocusable = false
                    background = null
                    // Android would keep it by the id, which is that of nobody here
                    isSaveEnabled = false
                }.also { addView(it, LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT).apply { marginStart = dp(14) }) }
            }
        }
        for (part in listOf(icon, both, title, words, switch)) part?.importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    /** What a press on the switch does; it has turned by then. */
    fun onSwitch(then: (Setting) -> Unit) = setOnClickListener {
        isChecked = !isChecked
        then(this)
    }

    override fun setEnabled(enabled: Boolean) {
        super.setEnabled(enabled)
        alpha = if (enabled) 1f else 0.5f
    }

    override fun getAccessibilityClassName(): CharSequence = if (switch == null) super.getAccessibilityClassName() else Switch::class.java.name

    override fun onInitializeAccessibilityNodeInfo(info: AccessibilityNodeInfo) {
        super.onInitializeAccessibilityNodeInfo(info)
        info.text = title.text
        if (words.isVisible) info.contentDescription = "${title.text}. ${words.text}"
        info.isCheckable = switch != null
        // Android 16 has a finer one, which says the same here
        @Suppress("DEPRECATION")
        info.isChecked = isChecked
    }
}

/** Settings that belong together: tiles that touch, with round corners around all of them. */
class Tiles(context: Context, attrs: AttributeSet?) : LinearLayout(context, attrs) {
    private var shown = emptyList<View>()

    init {
        orientation = VERTICAL
    }

    override fun onMeasure(width: Int, height: Int) {
        val now = children.filter(View::isVisible).toList()
        if (now != shown) {
            shown = now
            for (tile in now) shape(tile, first = tile === now.first(), last = tile === now.last())
        }
        super.onMeasure(width, height)
    }

    private fun shape(tile: View, first: Boolean, last: Boolean) {
        val top = dp(if (first) 24 else 4).toFloat()
        val bottom = dp(if (last) 24 else 4).toFloat()
        val ground = GradientDrawable().apply {
            setColor(context.getColor(R.color.raised))
            cornerRadii = floatArrayOf(top, top, top, top, bottom, bottom, bottom, bottom)
        }
        tile.background = RippleDrawable(ColorStateList.valueOf(context.getColor(R.color.press)), ground, null)
        (tile.layoutParams as LayoutParams).topMargin = if (first) 0 else dp(2)
    }
}
