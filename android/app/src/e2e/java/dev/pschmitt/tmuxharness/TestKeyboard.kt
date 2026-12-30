package dev.pschmitt.tmuxharness

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.inputmethodservice.InputMethodService
import android.net.Uri
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputContentInfo
import android.widget.TextView
import androidx.core.content.FileProvider
import java.io.File

/** A keyboard that does what the test says: its answer is the data of the broadcast. */
class TestKeyboard : InputMethodService() {
    @SuppressLint("SetTextI18n")
    override fun onCreateInputView(): View = TextView(this).apply {
        text = "The test's keyboard"
        height = 500
    }

    override fun onStartInput(attribute: EditorInfo, restarting: Boolean) {
        now = this
    }

    override fun onDestroy() {
        now = null
        super.onDestroy()
    }

    private fun carryOut(what: String, said: String): String {
        val field = currentInputConnection
        return when (what) {
            "offered" -> currentInputEditorInfo?.contentMimeTypes?.joinToString(" ") ?: ""
            "compose" -> "${field.setComposingText(said, 1)}"
            "finish" -> "${field.finishComposingText()}"
            "commit" -> {
                val (uri, type) = picture(this, said)
                "${field.commitContent(InputContentInfo(uri, ClipDescription("a picture", arrayOf(type)), null), InputConnection.INPUT_CONTENT_GRANT_READ_URI_PERMISSION, null)}"
            }

            "copy" -> {
                val (uri, type) = picture(this, said)
                getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData("a picture", arrayOf(type), ClipData.Item(uri)))
                "true"
            }

            "copy-text" -> {
                getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("words", said))
                "true"
            }

            else -> "what?"
        }
    }

    class Told : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            resultData = now?.carryOut(intent.getStringExtra("what").orEmpty(), intent.getStringExtra("said").orEmpty()) ?: "no field"
        }
    }

    private companion object {
        @SuppressLint("StaticFieldLeak")
        var now: TestKeyboard? = null

        /** Two pictures, one after the other: only the file as it is still has both. */
        val MOVES = (
            "474946383961010001008000001c5fa8ffffff21f90404140000002c00000000010001000002024401" +
                "0021f90404140000002c000000000100010000020244013b"
            ).chunked(2).map { it.toInt(16).toByte() }.toByteArray()

        fun picture(context: Context, ending: String): Pair<Uri, String> {
            val file = File(context.cacheDir, "test-pictures/a b.$ending").apply { parentFile!!.mkdirs() }
            val drawn = Bitmap.createBitmap(300, 200, Bitmap.Config.ARGB_8888).apply { eraseColor(0xff2288cc.toInt()) }
            when (ending) {
                "gif" -> file.writeBytes(MOVES)
                "webp" -> file.outputStream().use { drawn.compress(Bitmap.CompressFormat.WEBP_LOSSY, 80, it) }
                else -> file.outputStream().use { drawn.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            // As the stickers of some keyboards
            val type = if (ending == "webp") "image/webp.wasticker" else "image/$ending"
            return FileProvider.getUriForFile(context, "test.pictures", file) to type
        }
    }
}

/** Not among the app's own files for the app: another one's name. */
class TestPictures : FileProvider()
