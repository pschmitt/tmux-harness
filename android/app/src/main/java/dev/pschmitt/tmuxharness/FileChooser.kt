package dev.pschmitt.tmuxharness

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.FileProvider
import java.io.File

/** The files for an `<input type=file>`: from the phone, or a photo taken now. */
class FileChooser(private val activity: ComponentActivity) {
    private var waiting: ValueCallback<Array<Uri>>? = null
    private var photo: File? = null
    private val launcher = activity.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { answer ->
        val taken = photo?.takeIf { it.length() > 0 }
        val chosen = answer.data?.let(::all).orEmpty().filter { Shared.foreign(activity, it) }
        val files = when {
            answer.resultCode != Activity.RESULT_OK -> null
            chosen.isNotEmpty() -> chosen
            taken != null -> listOf(uriOf(taken))
            else -> null
        }
        waiting?.onReceiveValue(files?.toTypedArray())
        waiting = null
    }

    fun choose(callback: ValueCallback<Array<Uri>>, params: WebChromeClient.FileChooserParams) {
        waiting?.onReceiveValue(null)
        waiting = callback
        val types = params.acceptTypes.filter { it.contains('/') }
        val pick = Intent(Intent.ACTION_GET_CONTENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType(types.singleOrNull() ?: "*/*")
            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, params.mode == WebChromeClient.FileChooserParams.MODE_OPEN_MULTIPLE)
        if (types.size > 1) pick.putExtra(Intent.EXTRA_MIME_TYPES, types.toTypedArray())
        val all = Intent.createChooser(pick, activity.getString(R.string.attach))
            .putExtra(Intent.EXTRA_INITIAL_INTENTS, arrayOf(camera()))
        try {
            launcher.launch(all)
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(activity, R.string.no_app, Toast.LENGTH_LONG).show()
            waiting = null
            callback.onReceiveValue(null)
        }
    }

    /** The camera app writes the photo to a place of ours, so this needs no permission for the camera. */
    private fun camera(): Intent {
        val folder = File(activity.cacheDir, "photos").apply { mkdirs() }
        // The page has read those of before by now
        folder.listFiles()?.filter { it.lastModified() < System.currentTimeMillis() - DAY }?.forEach { it.delete() }
        val file = File(folder, "photo-${System.currentTimeMillis()}.jpg").also { photo = it }
        return Intent(MediaStore.ACTION_IMAGE_CAPTURE)
            .putExtra(MediaStore.EXTRA_OUTPUT, uriOf(file))
            .addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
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
