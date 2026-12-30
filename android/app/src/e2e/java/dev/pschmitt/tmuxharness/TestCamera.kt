package dev.pschmitt.tmuxharness

import android.annotation.SuppressLint
import android.app.Activity
import android.graphics.Bitmap
import android.os.Bundle
import android.provider.MediaStore
import android.widget.Button
import androidx.core.content.IntentCompat

/** One button, which takes a picture of nothing. Back leaves it without one. */
class TestCamera : Activity() {
    @SuppressLint("SetTextI18n")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val button = Button(this)
        button.text = "Take it"
        button.setOnClickListener {
            val to = IntentCompat.getParcelableExtra(intent, MediaStore.EXTRA_OUTPUT, android.net.Uri::class.java)!!
            val picture = Bitmap.createBitmap(400, 300, Bitmap.Config.ARGB_8888).apply { eraseColor(0xff2288cc.toInt()) }
            contentResolver.openOutputStream(to)!!.use { picture.compress(Bitmap.CompressFormat.JPEG, 90, it) }
            setResult(RESULT_OK)
            finish()
        }
        setContentView(button)
    }
}
