package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.content.res.ColorStateList
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.drawable.Animatable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.media.AudioManager
import android.media.MediaPlayer
import android.net.Uri
import android.os.CancellationSignal
import android.os.OperationCanceledException
import android.util.LruCache
import android.util.Size
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.accessibility.AccessibilityManager
import android.widget.BaseAdapter
import android.widget.FrameLayout
import android.widget.GridView
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.TextView
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.activity.ComponentDialog
import androidx.activity.addCallback
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.isInvisible
import androidx.core.view.isVisible
import androidx.core.view.updatePadding
import java.io.IOException
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException

/** The latest photos and videos over the page, with the camera as the first tile, and the ways to all other files. */
class AttachSheet(private val activity: ComponentActivity, private val wants: Wants, private val look: Look, private val ways: Ways) :
    ComponentDialog(activity, R.style.shell_sheet) {
    /** What it cannot do itself. */
    interface Ways {
        fun camera()
        fun gallery()
        fun files()
        fun allow()
        fun add(files: List<Uri>)

        /** Closed, with nothing. */
        fun nothing()
    }

    private val density = activity.resources.displayMetrics.density
    private val chosen = mutableListOf<Media.Item>()
    private var items = emptyList<Media.Item>()
    private var access = Media.Access.NONE
    private var large: Media.Item? = null

    /** It is known by now which there are. */
    private var known = false
    private var bars = 0 to 0
    private val pictures = object : LruCache<Media.Item, Bitmap>(32 * 1024) {
        override fun sizeOf(key: Media.Item, value: Bitmap) = value.byteCount / 1024
    }
    private val tiles = Tiles()
    private val readers = Executors.newFixedThreadPool(3)
    private val stop = CancellationSignal()

    private val sheet by lazy { find<Pull>(R.id.sheet) }
    private val grid by lazy { find<GridView>(R.id.grid) }
    private val bar by lazy { find<View>(R.id.bar) }
    private val video by lazy { find<VideoView>(R.id.video) }
    private val picture by lazy { find<ImageView>(R.id.large_picture) }

    /** What was chosen in it so far. */
    val files get() = chosen.map { it.uri }

    private fun <T : View> find(id: Int): T = requireViewById(id)

    private val plain by lazy { HarnessShell.plainInflater(activity, R.style.shell_sheet) }

    override fun getLayoutInflater(): LayoutInflater = plain

    init {
        setContentView(FrameLayout(context).also { layoutInflater.inflate(R.layout.shell_sheet, it) })
        val window = window!!
        window.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
        // The app's lock hides its window in the list of recent apps, on an older Android that way
        window.addFlags(activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        paint()
        with(WindowCompat.getInsetsController(window, window.decorView)) {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = !look.dark
        }
        val root = find<View>(R.id.root)
        ViewCompat.setOnApplyWindowInsetsListener(root) { _, insets ->
            val around = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            bars = around.top to around.bottom
            bar.updatePadding(top = dp(10), bottom = around.bottom + dp(10))
            find<View>(R.id.controls).setPadding(around.left, around.top, around.right, around.bottom)
            WindowInsetsCompat.CONSUMED
        }
        root.viewTreeObserver.addOnGlobalLayoutListener(::place)
        find<View>(R.id.around).alpha = 0f
        bar.translationY = 1e5f

        sheet.moved = { there ->
            find<View>(R.id.around).alpha = there
            bar.translationY = (1 - there) * bar.height
        }
        sheet.away = {
            ways.nothing()
            dismiss()
        }
        find<View>(R.id.around).setOnClickListener { sheet.leave() }
        find<View>(R.id.close).setOnClickListener { sheet.leave() }
        onBackPressedDispatcher.addCallback(this) { if (large != null) small() else sheet.leave() }

        find<View>(R.id.camera).setOnClickListener { ways.camera() }
        find<View>(R.id.gallery).setOnClickListener { ways.gallery() }
        find<View>(R.id.files).setOnClickListener { ways.files() }
        find<View>(R.id.allow).setOnClickListener { ways.allow() }
        find<View>(R.id.more).setOnClickListener { ways.allow() }
        find<View>(R.id.add).setOnClickListener { ways.add(files) }
        grid.adapter = tiles
        prepareLarge()
        setOnDismissListener {
            stop.cancel()
            readers.shutdownNow()
            video.stopPlayback()
        }
        refresh()
    }

    private fun dp(of: Int) = (of * density).toInt()

    // --- its colours

    private fun paint() {
        sheet.background = GradientDrawable().apply {
            setColor(look.sheet)
            cornerRadii = floatArrayOf(28f, 28f, 28f, 28f, 0f, 0f, 0f, 0f).map { it * density }.toFloatArray()
        }
        // What scrolls under it goes out in it
        bar.background = GradientDrawable(GradientDrawable.Orientation.BOTTOM_TOP, intArrayOf(look.sheet, look.sheet, look.sheet, look.sheet and 0xffffff))
        find<View>(R.id.handle).background = filled(look.quiet and 0xffffff or (0x66 shl 24), 2)
        find<View>(R.id.card).background = filled(look.knob, 16)
        for (id in listOf(R.id.title, R.id.why)) find<TextView>(id).setTextColor(look.text)
        for (id in listOf(R.id.hint, R.id.some_text)) find<TextView>(id).setTextColor(look.quiet)
        for (id in listOf(R.id.gallery, R.id.files, R.id.more)) pill(id, look.knob, look.text)
        for (id in listOf(R.id.add, R.id.add_large, R.id.allow)) pill(id, look.act, look.onAct)
        pill(R.id.choose, DIM, Color.WHITE)
        camera(find(R.id.camera), 16)
        find<ImageButton>(R.id.close).apply {
            background = pressed(look.knob, 24, 4)
            imageTintList = ColorStateList.valueOf(look.text)
        }
        find<ImageButton>(R.id.close_large).background = pressed(DIM, 24, 0)
    }

    private fun camera(view: View, corner: Int) {
        view.background = pressed(look.knob, corner, 0)
        with(view.requireViewById<TextView>(R.id.camera_label)) {
            setTextColor(look.text)
            compoundDrawableTintList = ColorStateList.valueOf(look.act)
        }
    }

    private fun pill(id: Int, color: Int, text: Int) = with(find<TextView>(id)) {
        background = pressed(color, 24, 0)
        setTextColor(text)
        compoundDrawableTintList = ColorStateList.valueOf(text)
    }

    private fun filled(color: Int, corner: Int) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = corner * density
    }

    /** [within]: smaller than what takes the finger. */
    private fun pressed(color: Int, corner: Int, within: Int) =
        RippleDrawable(ColorStateList.valueOf(0x40808080), filled(color, corner), null).apply {
            setLayerInset(0, dp(within), dp(within), dp(within), dp(within))
        }

    // --- its size

    /** As high as what is in it, at first not much more than half of the screen, and on a wide one not all of its width. */
    private fun place() {
        val root = find<View>(R.id.root)
        if (root.width == 0) return
        val width = minOf(root.width, dp(640))
        val most = root.height - bars.first - dp(8)
        val columns = maxOf(3, width / dp(150))
        if (sheet.layoutParams.height != most || sheet.layoutParams.width != width || grid.numColumns != columns) {
            sheet.layoutParams = sheet.layoutParams.also {
                it.width = width
                it.height = most
            }
            bar.layoutParams = bar.layoutParams.also { it.width = width }
            grid.numColumns = columns
        }
        grid.updatePadding(bottom = bar.height)
        val inside = if (!grid.isVisible) find<View>(R.id.ask).height else if (!known) most else {
            val side = (width - grid.paddingStart - grid.paddingEnd - (columns - 1) * grid.horizontalSpacing) / columns
            ((items.size + columns) / columns) * (side + grid.verticalSpacing)
        }
        val some = find<View>(R.id.some).let { if (it.isVisible) it.height else 0 }
        val content = find<View>(R.id.head).height + some + inside + bar.height
        val low = root.height < dp(480) || activity.getSystemService(AccessibilityManager::class.java).isTouchExplorationEnabled
        val full = maxOf(0, most - content)
        sheet.room(full.toFloat(), (if (low) full else maxOf(full, most - root.height * 3 / 5)).toFloat())
    }

    // --- what is in it

    /** Looks again what there is, and what the app may see. */
    fun refresh() {
        access = Media.access(activity, wants)
        draw()
        if (access == Media.Access.NONE) return
        read {
            val latest = Media.latest(activity.contentResolver, wants)
            sheet.post {
                items = latest
                known = true
                // Android may have taken some back
                chosen.retainAll(latest.toSet())
                draw()
            }
        }
    }

    private fun draw() {
        val none = access == Media.Access.NONE
        find<View>(R.id.ask).isVisible = none
        find<View>(R.id.some).isVisible = access == Media.Access.SOME
        find<View>(R.id.hint).isVisible = items.isNotEmpty()
        grid.isVisible = !none
        tiles.notifyDataSetChanged()
        count()
    }

    private fun toggle(item: Media.Item) {
        if (!chosen.remove(item)) {
            if (!wants.many) chosen.clear()
            chosen += item
        }
        for (at in 0 until grid.childCount) (grid.getChildAt(at) as? Tile)?.let { tile -> tile.choose(chosen.indexOf(tile.item) + 1, look, slow = true) }
        count()
    }

    private fun count() {
        val many = chosen.size
        find<TextView>(R.id.title).text = if (many == 0) activity.getString(R.string.shell_attach) else activity.resources.getQuantityString(R.plurals.shell_chosen_these, many, many)
        with(find<TextView>(R.id.add)) {
            if (many > 0) text = activity.getString(R.string.shell_add_these, many)
            isInvisible = many == 0
        }
    }

    /** It takes the finger itself: the grid would lose a press that another one follows at once. */
    private fun made(parent: ViewGroup) = (layoutInflater.inflate(R.layout.shell_tile, parent, false) as Tile).also { tile ->
        tile.setOnClickListener { tile.item?.let(::toggle) }
        tile.setOnLongClickListener { tile.item?.let(::enlarge) != null }
    }

    private inner class Tiles : BaseAdapter() {
        // The camera, then the pictures
        override fun getCount() = if (access == Media.Access.NONE) 0 else items.size + 1

        override fun getItem(at: Int) = items.getOrNull(at - 1)

        override fun getItemId(at: Int) = at.toLong()

        override fun getViewTypeCount() = 2

        override fun getItemViewType(at: Int) = if (at == 0) 0 else 1

        override fun getView(at: Int, old: View?, parent: ViewGroup): View {
            if (at == 0) return old ?: Square(parent).also {
                camera(it, 12)
                it.setOnClickListener { ways.camera() }
            }
            val tile = old as Tile? ?: made(parent)
            val item = items[at - 1]
            val there = pictures.get(item)
            tile.show(item, there, look)
            tile.choose(chosen.indexOf(item) + 1, look, slow = false)
            if (there == null) load(item, tile)
            return tile
        }
    }

    @SuppressLint("ViewConstructor")
    private class Square(parent: ViewGroup) : FrameLayout(parent.context) {
        init {
            HarnessShell.plainInflater(context, R.style.shell_sheet).inflate(R.layout.shell_camera, this)
        }

        override fun onMeasure(width: Int, height: Int) = super.onMeasure(width, width)
    }

    private fun load(item: Media.Item, tile: Tile) = read {
        // It was scrolled away before its turn came
        if (tile.item != item) return@read
        val side = maxOf(tile.width, dp(120))
        val bitmap = try {
            activity.contentResolver.loadThumbnail(item.uri, Size(side, side), stop)
        } catch (_: OperationCanceledException) {
            return@read
        } catch (_: IOException) {
            null
        } catch (_: SecurityException) {
            null
        }
        if (bitmap != null) pictures.put(item, bitmap)
        tile.post { if (tile.item == item) if (bitmap != null) tile.picture(bitmap) else tile.broken(look) }
    }

    private fun read(what: () -> Unit) {
        try {
            readers.execute(what)
        } catch (_: RejectedExecutionException) {
            // It is closed
        }
    }

    // --- one of them, large

    /** False: there is none. */
    private fun beside(by: Int): Boolean {
        val next = items.getOrNull(items.indexOf(large) + by) ?: return false
        enlarge(next)
        return true
    }

    private fun prepareLarge() {
        find<View>(R.id.close_large).setOnClickListener { small() }
        find<View>(R.id.choose).setOnClickListener {
            large?.let(::toggle)
            say()
        }
        find<View>(R.id.add_large).setOnClickListener { ways.add(files.ifEmpty { listOfNotNull(large?.uri) }) }
        Swipe(find(R.id.controls), listOf(picture, video), ::beside, ::small)
        video.setAudioFocusRequest(AudioManager.AUDIOFOCUS_NONE)
        video.setOnPreparedListener {
            it.isLooping = true
            // Nobody asked for a sound
            it.setVolume(0f, 0f)
        }
        video.setOnInfoListener { _, what, _ ->
            if (what == MediaPlayer.MEDIA_INFO_VIDEO_RENDERING_START) picture.isVisible = false
            true
        }
        // Then its picture stays, if there is one
        video.setOnErrorListener { _, _, _ ->
            if (large?.let(pictures::get) == null) unseen()
            true
        }
    }

    private fun enlarge(item: Media.Item) {
        large = item
        find<View>(R.id.large).isVisible = true
        behind(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS)
        WindowCompat.getInsetsController(window!!, window!!.decorView).isAppearanceLightNavigationBars = false
        picture.isVisible = true
        picture.scaleType = ImageView.ScaleType.FIT_CENTER
        picture.setImageBitmap(pictures.get(item))
        video.stopPlayback()
        video.isVisible = item.video
        say()
        if (item.video) {
            video.setVideoURI(item.uri)
            video.start()
        } else {
            val most = maxOf(find<View>(R.id.root).width, find<View>(R.id.root).height)
            read {
                val whole = try {
                    ImageDecoder.decodeDrawable(ImageDecoder.createSource(activity.contentResolver, item.uri)) { decoder, info, _ ->
                        val scale = maxOf(info.size.width, info.size.height) / most.toDouble()
                        if (scale > 1) decoder.setTargetSize(maxOf(1, (info.size.width / scale).toInt()), maxOf(1, (info.size.height / scale).toInt()))
                    }
                } catch (_: IOException) {
                    null
                } catch (_: SecurityException) {
                    null
                }
                picture.post {
                    if (large != item) return@post
                    if (whole == null) return@post unseen()
                    picture.setImageDrawable(whole)
                    (whole as? Animatable)?.start()
                }
            }
        }
    }

    /** A screen reader has no use for the sheet while something covers it. */
    private fun behind(how: Int) {
        sheet.importantForAccessibility = how
        bar.importantForAccessibility = how
    }

    /** It cannot be shown, but added all the same. */
    private fun unseen() {
        picture.scaleType = ImageView.ScaleType.CENTER
        picture.setImageResource(R.drawable.shell_image_off)
    }

    private fun say() {
        val there = large in chosen
        with(find<TextView>(R.id.choose)) {
            setText(if (there) R.string.shell_chosen else R.string.shell_choose)
            setCompoundDrawablesRelativeWithIntrinsicBounds(if (there) R.drawable.shell_check else R.drawable.shell_add, 0, 0, 0)
        }
        find<TextView>(R.id.add_large).text = if (chosen.isEmpty()) activity.getString(R.string.shell_add) else activity.getString(R.string.shell_add_these, chosen.size)
    }

    private fun small() {
        large = null
        video.stopPlayback()
        picture.setImageDrawable(null)
        find<View>(R.id.large).isVisible = false
        behind(View.IMPORTANT_FOR_ACCESSIBILITY_AUTO)
        WindowCompat.getInsetsController(window!!, window!!.decorView).isAppearanceLightNavigationBars = !look.dark
    }

    private companion object {
        /** On a picture. */
        const val DIM = 0x99 shl 24 or 0x202020
    }
}
