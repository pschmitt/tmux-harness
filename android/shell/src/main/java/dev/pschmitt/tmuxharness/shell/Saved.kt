package dev.pschmitt.tmuxharness.shell

import android.content.ContentResolver
import android.content.ContentValues
import android.provider.MediaStore
import android.util.Base64
import android.webkit.CookieManager
import android.webkit.MimeTypeMap
import android.webkit.URLUtil
import java.io.IOException
import java.io.InputStream

/** A download of the page, into the phone's Downloads. Not with Android's download manager, which would have to be given the session. */
object Saved {
    /** Its name there. For a thread that may wait. */
    fun save(to: ContentResolver, server: Server, url: String, disposition: String?): String {
        if (url.startsWith("data:")) {
            val (type, bytes) = decode(url)
            val ending = MimeTypeMap.getSingleton().getExtensionFromMimeType(type) ?: "bin"
            return write(to, "image.$ending", type, bytes.inputStream())
        }
        if (!server.owns(url)) throw IOException("not of the server")
        return server.request(url.removePrefix(server.origin).ifEmpty { "/" }, cookies = CookieManager.getInstance().getCookie(url)) { answer ->
            if (answer.responseCode != 200) throw IOException("${answer.responseCode}")
            val type = answer.contentType?.substringBefore(';')?.trim() ?: "application/octet-stream"
            val name = URLUtil.guessFileName(url, answer.getHeaderField("Content-Disposition") ?: disposition, type)
            answer.inputStream.use { write(to, name, type, it) }
        }
    }

    fun decode(url: String): Pair<String, ByteArray> {
        val head = url.substringBefore(',', "")
        if (!head.endsWith(";base64")) throw IOException("not base64")
        val type = head.removePrefix("data:").removeSuffix(";base64").substringBefore(';').ifEmpty { "application/octet-stream" }
        return type to try {
            Base64.decode(url.substring(head.length + 1), Base64.DEFAULT)
        } catch (e: IllegalArgumentException) {
            throw IOException(e)
        }
    }

    private fun write(to: ContentResolver, name: String, type: String, from: InputStream): String {
        val downloads = MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, name)
            put(MediaStore.Downloads.MIME_TYPE, type)
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val file = to.insert(downloads, values) ?: throw IOException("no place in Downloads")
        try {
            to.openOutputStream(file)?.use { from.copyTo(it) } ?: throw IOException("cannot be written")
            to.update(file, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
        } catch (e: IOException) {
            to.delete(file, null, null)
            throw e
        }
        return name
    }
}
