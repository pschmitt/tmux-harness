package dev.pschmitt.tmuxharness.shell

import android.Manifest.permission.READ_EXTERNAL_STORAGE
import android.Manifest.permission.READ_MEDIA_IMAGES
import android.Manifest.permission.READ_MEDIA_VIDEO
import android.Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED
import android.content.ContentResolver
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.provider.MediaStore
import android.provider.MediaStore.Files.FileColumns

/** The phone's latest photos and videos, as far as Android lets the app see them. */
object Media {
    /** Some: those that the user chose for the app, from Android 14 on. */
    enum class Access { ALL, SOME, NONE }

    class Item(private val id: Long, val video: Boolean, /** Milliseconds. */ val length: Long, /** Unix seconds. */ val at: Long) {
        val uri get() = ContentUris.withAppendedId(if (video) MediaStore.Video.Media.EXTERNAL_CONTENT_URI else MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)

        override fun equals(other: Any?) = other is Item && other.id == id

        override fun hashCode() = id.hashCode()
    }

    /** More than anybody looks through here: the gallery has the rest. */
    private const val LATEST = 300

    /** An app made for an older Android goes on with the older permission. */
    fun permissions(context: Context, wants: Wants): Array<String> {
        if (Build.VERSION.SDK_INT < 33 || context.applicationInfo.targetSdkVersion < 33) return arrayOf(READ_EXTERNAL_STORAGE)
        val both = listOfNotNull(READ_MEDIA_IMAGES.takeIf { wants.images }, READ_MEDIA_VIDEO.takeIf { wants.videos })
        return (if (Build.VERSION.SDK_INT < 34) both else both + READ_MEDIA_VISUAL_USER_SELECTED).toTypedArray()
    }

    fun access(context: Context, wants: Wants): Access {
        val (given, not) = permissions(context, wants).partition { context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }
        return when {
            // With all of them that one is of no account
            not.all { Build.VERSION.SDK_INT >= 34 && it == READ_MEDIA_VISUAL_USER_SELECTED } -> Access.ALL
            given.isNotEmpty() -> Access.SOME
            else -> Access.NONE
        }
    }

    /** From Android 13 on an app can give back what it was allowed. It takes effect once the app is not running. */
    fun giveBack(context: Context) {
        if (Build.VERSION.SDK_INT < 33) return
        val given = permissions(context, Wants(emptyList(), many = true, capture = false) { null })
            .filter { context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }
        if (given.isNotEmpty()) context.revokeSelfPermissionsOnKill(given)
    }

    /** Newest first. For a thread that may wait. */
    fun latest(from: ContentResolver, wants: Wants): List<Item> {
        val kinds = listOfNotNull(FileColumns.MEDIA_TYPE_IMAGE.takeIf { wants.images }, FileColumns.MEDIA_TYPE_VIDEO.takeIf { wants.videos })
        val how = Bundle().apply {
            putString(ContentResolver.QUERY_ARG_SQL_SELECTION, "${FileColumns.MEDIA_TYPE} IN (${kinds.joinToString()})")
            putString(ContentResolver.QUERY_ARG_SQL_SORT_ORDER, "${FileColumns.DATE_ADDED} DESC, ${FileColumns._ID} DESC")
            // Not all of them, if only some of them are wanted
            if (wants.types.all { it.endsWith("/*") }) putInt(ContentResolver.QUERY_ARG_LIMIT, LATEST)
        }
        val what = arrayOf(FileColumns._ID, FileColumns.MEDIA_TYPE, FileColumns.MIME_TYPE, FileColumns.DURATION, FileColumns.DATE_ADDED)
        val all = mutableListOf<Item>()
        try {
            from.query(MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL), what, how, null)?.use { row ->
                while (all.size < LATEST && row.moveToNext()) {
                    if (!wants.takes(row.getString(2) ?: continue)) continue
                    all += Item(row.getLong(0), row.getInt(1) == FileColumns.MEDIA_TYPE_VIDEO, row.getLong(3), row.getLong(4))
                }
            }
        } catch (_: SecurityException) {
            // Taken back a moment ago
        }
        return all
    }

    /** As a clock shows it: 0:07, 1:02:03. */
    fun clock(length: Long): String {
        val seconds = maxOf(1, (length + 500) / 1000)
        val (hours, minutes) = seconds / 3600 to seconds / 60 % 60
        return (if (hours > 0) "$hours:${"$minutes".padStart(2, '0')}" else "$minutes") + ":" + "${seconds % 60}".padStart(2, '0')
    }
}
