package dev.pschmitt.tmuxharness.shell

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.core.content.IntentCompat
import java.io.IOException

/** What another app shared: it waits here until the page can take it. */
class Shared(val text: String, val files: List<File>) {
    class File(val name: String, val type: String, val bytes: ByteArray)

    class TooLarge : IOException()

    companion object {
        /** All at once, as they go to the page through memory. */
        const val LIMIT = 100 * 1024 * 1024
        private const val MANY = 20

        fun isIn(intent: Intent) = intent.action == Intent.ACTION_SEND || intent.action == Intent.ACTION_SEND_MULTIPLE

        /** Reads all of it now: the permission to do so ends with the activity. For a thread that may wait. */
        fun read(context: Context, intent: Intent): Shared {
            val streams = when (intent.action) {
                Intent.ACTION_SEND_MULTIPLE ->
                    IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()

                else -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            }
            return Shared(textOf(intent), files(context, streams.filter { foreign(context, it) }))
        }

        /** What an app got another way, and vouches for. For a thread that may wait. */
        @JvmStatic
        fun of(context: Context, text: String, uris: List<Uri>) = Shared(text, files(context, uris))

        /** Images without a name that says anything. For a thread that may wait. */
        internal fun images(context: Context, images: List<HarnessView.Image>): List<File> =
            files(context, images.map { it.uri }).zip(images) { file, image -> imageType(image.type).let { File(pasted(it), it, file.bytes) } }

        /** Stickers have types of their own, as `image/webp.wasticker`. */
        internal fun imageType(type: String) = if (type.startsWith("image/webp.")) "image/webp" else type

        /** As the page calls what is pasted there. */
        internal fun pasted(type: String) = "pasted." + type.removePrefix("image/").substringBefore('+')

        private fun files(context: Context, uris: List<Uri>): List<File> {
            var left = LIMIT
            return uris.take(MANY).map { uri -> read(context.contentResolver, uri, left).also { left -= it.bytes.size } }
        }

        private fun textOf(intent: Intent) =
            listOf(Intent.EXTRA_SUBJECT, Intent.EXTRA_TEXT)
                .mapNotNull { intent.getCharSequenceExtra(it)?.toString()?.trim() }
                .filter { it.isNotEmpty() }.distinct().joinToString("\n").take(200_000)

        /** Not a path, nor what is the app's own: another app could have it send its own secrets. */
        fun foreign(context: Context, uri: Uri) =
            uri.scheme == ContentResolver.SCHEME_CONTENT &&
                uri.authority?.substringAfterLast('@')?.startsWith(context.packageName) == false

        private fun read(from: ContentResolver, uri: Uri, most: Int): File {
            val bytes = from.openInputStream(uri)?.use { it.upTo(most + 1) } ?: throw IOException("nothing there")
            if (bytes.size > most) throw TooLarge()
            val name = from.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
            return File((name ?: uri.lastPathSegment ?: "file").substringAfterLast('/').take(200), from.getType(uri) ?: "application/octet-stream", bytes)
        }
    }
}
