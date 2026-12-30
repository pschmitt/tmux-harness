package dev.pschmitt.tmuxharness

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.speech.RecognitionService
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import dev.pschmitt.tmuxharness.shell.Ear
import dev.pschmitt.tmuxharness.shell.Sound
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread
import kotlin.math.PI
import kotlin.math.sin

/**
 * Stands in for the phone's speech recognition. The test says what it hears (`drive.py`, `hears`), and is told how it
 * was started and how much sound it was given.
 */
class TestRecognition : RecognitionService() {
    private var callback: Callback? = null

    override fun onStartListening(intent: Intent, listener: Callback) {
        now = this
        callback = listener
        starts++
        given = 0
        asked = intent
        listener.readyForSpeech(Bundle())
        @Suppress("DEPRECATION")
        val sound = intent.getParcelableExtra<ParcelFileDescriptor>(RecognizerIntent.EXTRA_AUDIO_SOURCE) ?: return
        thread {
            ParcelFileDescriptor.AutoCloseInputStream(sound).use { from ->
                val part = ByteArray(1600)
                while (true) {
                    val got = from.read(part)
                    if (got < 0) break
                    if (callback === listener) given += got
                }
            }
            // As Google's: the last words, and then the end
            if (callback === listener) carryOut("over", "")
        }
    }

    override fun onStopListening(listener: Callback) = Unit
    override fun onCancel(listener: Callback) {
        if (callback === listener) callback = null
    }

    fun carryOut(what: String, said: String): String {
        if (what == "asked") return asked?.run {
            "starts=$starts given=$given language=${getStringExtra(RecognizerIntent.EXTRA_LANGUAGE)} names=${getStringArrayListExtra(RecognizerIntent.EXTRA_BIASING_STRINGS)?.size ?: 0}"
        } ?: "nothing"
        val to = callback ?: return "nobody listens"
        val words = Bundle().apply { putStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION, arrayListOf(said)) }
        when (what) {
            "partial" -> to.partialResults(words).also { last = said }
            "segment" -> {
                to.endOfSpeech()
                to.segmentResults(words)
                last = ""
            }
            "over" -> {
                if (last.isNotEmpty()) carryOut("segment", last)
                callback = null
                to.endOfSegmentedSession()
            }
            "error" -> {
                callback = null
                to.error(said.toInt())
            }
            else -> return "what?"
        }
        return "done"
    }

    class Told : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            resultData = now?.carryOut(intent.getStringExtra("what").orEmpty(), intent.getStringExtra("said").orEmpty()) ?: "nobody listens"
        }
    }

    private companion object {
        @SuppressLint("StaticFieldLeak")
        var now: TestRecognition? = null
        var asked: Intent? = null
        var starts = 0

        @Volatile
        var given = 0
        var last = ""
    }
}

/** Never the microphone: what the test puts into said.pcm, spoken by a machine, or else a tone that comes and goes. All as slowly as somebody speaks. */
class TestSound : ContentProvider() {
    override fun onCreate(): Boolean {
        Ear.sound = { context, _ -> File(context.filesDir, "said.pcm").takeIf(File::exists)?.let(::Said) ?: Tone() }
        return true
    }

    /** Then it is quiet. */
    private class Said(file: File) : Sound {
        @Volatile
        private var over = false
        private var at = 0
        private val all = file.readBytes().let { bytes -> ShortArray(bytes.size / 2).also { ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer().get(it) } }

        override fun open() = true

        override fun read(into: ShortArray): Boolean {
            Thread.sleep(into.size * 1000L / Sound.RATE)
            for (i in into.indices) into[i] = all.getOrElse(at++) { 0 }
            return !over
        }

        override fun close() {
            over = true
        }
    }

    private class Tone : Sound {
        @Volatile
        private var over = false
        private var at = 0

        override fun open() = true

        override fun read(into: ShortArray): Boolean {
            Thread.sleep(into.size * 1000L / Sound.RATE)
            for (i in into.indices) {
                val loud = 9000 * (1 + sin(2 * PI * at / Sound.RATE / 0.9)) / 2
                into[i] = (loud * sin(2 * PI * 300 * at++ / Sound.RATE)).toInt().toShort()
            }
            return !over
        }

        override fun close() {
            over = true
        }
    }

    override fun query(uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, order: String?) = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, args: Array<String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<String>?) = 0
}
