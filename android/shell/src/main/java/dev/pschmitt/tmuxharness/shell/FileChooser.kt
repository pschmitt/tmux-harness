package dev.pschmitt.tmuxharness.shell

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Bundle
import android.os.SystemClock
import android.provider.MediaStore
import android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS
import android.webkit.MimeTypeMap
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResult
import androidx.activity.result.ActivityResultCallback
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContract
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.core.content.FileProvider
import androidx.core.net.toUri
import java.io.File

/** The files for an `<input type=file>`: from the phone, or a photo taken now. */
internal class FileChooser(private val activity: ComponentActivity, private val around: Around, launchers: Launchers) {
    /** Where the ways to other apps are registered. */
    interface Launchers {
        fun <I, O> register(key: String, contract: ActivityResultContract<I, O>, answer: ActivityResultCallback<O>): ActivityResultLauncher<I>
    }


    interface Around {
        /** The app's own sheet is wanted. */
        val sheet: Boolean
        val look: Look

        /** Files for a page that is not there any more: Android had ended the app while they were chosen. */
        fun late(files: List<Uri>)
    }

    /** The page takes no other files until this was answered. */
    private var waiting: ValueCallback<Array<Uri>>? = null
    private var wants: Wants? = null
    private var sheet: AttachSheet? = null

    /** Another app is in front to choose something, and what had been chosen before that. */
    private var out = false
    private var before = emptyList<Uri>()
    private var photo: File? = null
    private var asked = 0L

    private val launcher = launchers.register("files", ActivityResultContracts.StartActivityForResult(), ::back)
    private val permission = launchers.register("photos", ActivityResultContracts.RequestMultiplePermissions()) {
        val wants = wants ?: return@register
        // Android refuses by itself after the second no. The settings are the only way then
        val silent = SystemClock.elapsedRealtime() - asked < 400
        if (silent && Media.access(activity, wants) == Media.Access.NONE) settings()
        sheet?.refresh()
    }

    private val lens = launchers.register("camera", ActivityResultContracts.RequestPermission()) { granted ->
        val wants = wants
        when {
            granted && wants != null && waiting != null -> go(camera(wants))
            sheet == null -> answer(emptyList())
        }
    }

    fun choose(callback: ValueCallback<Array<Uri>>, params: WebChromeClient.FileChooserParams) {
        answer(emptyList())
        waiting = callback
        val wants = Wants(params.acceptTypes.toList(), params.mode == WebChromeClient.FileChooserParams.MODE_OPEN_MULTIPLE, params.isCaptureEnabled) {
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(it)
        }
        this.wants = wants
        when {
            !around.sheet -> go(
                Intent.createChooser(files(wants), activity.getString(R.string.shell_attach)).putExtra(Intent.EXTRA_INITIAL_INTENTS, arrayOf(camera(wants))),
            )

            !wants.images && !wants.videos -> go(files(wants))
            wants.capture -> photograph(wants)
            else -> sheet = AttachSheet(activity, wants, around.look, object : AttachSheet.Ways {
                override fun camera() = photograph(wants)
                override fun gallery() = go(gallery(wants))
                override fun files() = go(files(wants))
                override fun allow() {
                    asked = SystemClock.elapsedRealtime()
                    permission.launch(Media.permissions(activity, wants))
                }

                override fun add(files: List<Uri>) = answer(files)
                override fun nothing() = answer(emptyList())
            }).also { it.show() }
        }
    }

    /** Whatever happens, the page gets its answer: without one its button does nothing any more. */
    private fun answer(files: List<Uri>) {
        val page = waiting
        waiting = null
        close()
        page?.onReceiveValue(files.distinct().takeIf { it.isNotEmpty() }?.toTypedArray())
    }

    private fun close() {
        val open = sheet
        sheet = null
        open?.dismiss()
    }

    private fun go(to: Intent) {
        // A second press while the first is on its way
        if (out) return
        out = true
        before = sheet?.files.orEmpty()
        try {
            launcher.launch(to)
        } catch (_: ActivityNotFoundException) {
            out = false
            Toast.makeText(activity, R.string.shell_no_app, Toast.LENGTH_LONG).show()
            if (sheet == null) answer(emptyList())
        }
    }

    private fun back(from: ActivityResult) {
        out = false
        val taken = photo?.takeIf { it.length() > 0 }
        photo = null
        val chosen = from.data?.let(::all).orEmpty().filter { Shared.foreign(activity, it) }
        val got = if (from.resultCode != Activity.RESULT_OK) emptyList() else chosen.ifEmpty { listOfNotNull(taken?.let(::uriOf)) }
        when {
            waiting == null -> if (got.isNotEmpty()) around.late(got)
            got.isNotEmpty() -> answer(before + got)
            // It is still there, as it was left
            sheet != null -> Unit
            else -> answer(before)
        }
    }

    // --- what comes between

    /** The app is in front again: there may be new photos. */
    fun refresh() = sheet?.refresh()

    /** Something is being chosen, here or in another app. */
    val busy get() = waiting != null || out

    /** The app's lock is over the page. What another app is still asked for goes on. */
    fun covered() = if (out) close() else answer(emptyList())

    fun save(to: Bundle) = to.putString("photo", photo?.path.takeIf { out })

    fun restore(from: Bundle) {
        photo = from.getString("photo")?.let(::File)
    }

    // --- the other apps

    private fun files(wants: Wants): Intent {
        val pick = Intent(Intent.ACTION_GET_CONTENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType(wants.types.singleOrNull() ?: "*/*")
            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, wants.many)
        return if (wants.types.size > 1) pick.putExtra(Intent.EXTRA_MIME_TYPES, wants.types.toTypedArray()) else pick
    }

    /** Android's own, which needs no permission. */
    private fun gallery(wants: Wants): Intent {
        val only = wants.types.singleOrNull()?.takeIf { !it.endsWith("/*") }
        val what = when {
            only != null -> PickVisualMedia.SingleMimeType(only)
            !wants.videos -> PickVisualMedia.ImageOnly
            !wants.images -> PickVisualMedia.VideoOnly
            else -> PickVisualMedia.ImageAndVideo
        }
        val request = PickVisualMediaRequest.Builder().setMediaType(what).build()
        return if (wants.many) ActivityResultContracts.PickMultipleVisualMedia().createIntent(activity, request) else PickVisualMedia().createIntent(activity, request)
    }

    /** The camera app writes the photo to a place of ours, so this needs no permission for the camera. */
    @SuppressLint("QueryPermissionsNeeded")
    private fun camera(wants: Wants): Intent {
        val folder = File(activity.cacheDir, "photos").apply { mkdirs() }
        // The page has read those of before by now
        folder.listFiles()?.filter { it.lastModified() < System.currentTimeMillis() - DAY }?.forEach { it.delete() }
        val now = System.currentTimeMillis()
        val file = File(folder, if (wants.images) "photo-$now.jpg" else "video-$now.mp4").also { photo = it }
        val take = Intent(if (wants.images) MediaStore.ACTION_IMAGE_CAPTURE else MediaStore.ACTION_VIDEO_CAPTURE)
            .putExtra(MediaStore.EXTRA_OUTPUT, uriOf(file))
            .addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        // The device test brings a camera in the app itself; Android asks only the phone's own
        val own = Intent(take).setPackage(activity.packageName)
        return if (own.resolveActivity(activity.packageManager) != null) own else take
    }

    /** An app that has the permission for the camera in its manifest may only start one once it was given that. */
    private fun photograph(wants: Wants) {
        val named = activity.packageManager.getPackageInfo(activity.packageName, PackageManager.GET_PERMISSIONS).requestedPermissions.orEmpty()
        if (Manifest.permission.CAMERA !in named || activity.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) go(camera(wants))
        else lens.launch(Manifest.permission.CAMERA)
    }

    private fun settings() {
        activity.startActivity(Intent(ACTION_APPLICATION_DETAILS_SETTINGS, "package:${activity.packageName}".toUri()))
        Toast.makeText(activity, R.string.shell_photos_refused, Toast.LENGTH_LONG).show()
    }

    private fun uriOf(file: File) = FileProvider.getUriForFile(activity, "${activity.packageName}.photos", file)

    private fun all(answer: Intent): List<Uri> {
        val clip = answer.clipData ?: return listOfNotNull(answer.data)
        return (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
    }

    private companion object {
        const val DAY = 24 * 3600 * 1000L
    }
}
