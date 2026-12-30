package dev.pschmitt.tmuxharness.shell

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Bitmap
import android.graphics.Outline
import android.graphics.drawable.GradientDrawable
import android.text.format.DateUtils
import android.util.AttributeSet
import android.view.View
import android.view.ViewOutlineProvider
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.TextView
import androidx.core.view.ViewCompat

/** A photo or video in the sheet: a square, with its number if it is chosen. */
class Tile(context: Context, attrs: AttributeSet?) : FrameLayout(context, attrs) {
    private val picture by lazy { findViewById<ImageView>(R.id.picture) }
    private val length by lazy { findViewById<TextView>(R.id.length) }
    private val number by lazy { findViewById<TextView>(R.id.number) }
    var item: Media.Item? = null
        private set

    override fun onMeasure(width: Int, height: Int) = super.onMeasure(width, width)

    override fun onFinishInflate() {
        super.onFinishInflate()
        round(this, 12f)
        round(picture, 12f)
    }

    fun show(item: Media.Item, bitmap: Bitmap?, look: Look) {
        val same = this.item == item
        this.item = item
        if (!same || bitmap != null) picture(bitmap)
        length.visibility = if (item.video) VISIBLE else GONE
        length.text = Media.clock(item.length)
        val at = DateUtils.formatDateTime(context, item.at * 1000, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME)
        contentDescription = if (item.video) context.getString(R.string.shell_video_of, length.text, at) else context.getString(R.string.shell_photo_of, at)
    }

    /** Null: there is none yet. */
    fun picture(bitmap: Bitmap?) {
        picture.scaleType = ImageView.ScaleType.CENTER_CROP
        picture.imageTintList = null
        picture.setImageBitmap(bitmap)
    }

    /** It cannot be read. */
    fun broken(look: Look) {
        picture.scaleType = ImageView.ScaleType.CENTER
        picture.imageTintList = ColorStateList.valueOf(look.quiet)
        picture.setImageResource(R.drawable.shell_image_off)
    }

    /** [place]: 0 if it is not chosen. [slow]: the change is seen. */
    fun choose(place: Int, look: Look, slow: Boolean) {
        val chosen = place > 0
        setBackgroundColor(if (chosen) look.act and 0xffffff or (0x66 shl 24) else look.knob)
        number.text = if (chosen) "$place" else ""
        number.setTextColor(look.onAct)
        number.background = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(if (chosen) look.act else 0x40000000)
            setStroke((resources.displayMetrics.density * 2).toInt(), if (chosen) look.act else Look.WHITE)
        }
        ViewCompat.setStateDescription(this, if (chosen) context.getString(R.string.shell_chosen_as, place) else null)
        val size = if (chosen) 0.84f else 1f
        picture.animate().cancel()
        if (slow) {
            picture.animate().scaleX(size).scaleY(size).setDuration(140).start()
        } else {
            picture.scaleX = size
            picture.scaleY = size
        }
    }

    companion object {
        fun round(view: View, dp: Float) {
            view.outlineProvider = object : ViewOutlineProvider() {
                override fun getOutline(of: View, outline: Outline) = outline.setRoundRect(0, 0, of.width, of.height, dp * of.resources.displayMetrics.density)
            }
            view.clipToOutline = true
        }
    }
}
