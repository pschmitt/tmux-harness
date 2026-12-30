package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.Resources
import android.media.AudioFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.provider.Settings
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import java.io.IOException

/**
 * What the phone has for speech. Where it can be on the phone itself, that is the app's own recognizer or else Android's,
 * and when neither of them does, that is said: the one that the user chose in Android, which may ask its maker's servers,
 * is taken only by those who want it, and on phones that have nothing of their own.
 *
 * From Android 13 on, a recognizer can be given the sound: then nothing is lost between two goes or from one recognizer
 * to the next, nothing beeps, and a headset can be used. Those that are not known to take it use the microphone themselves.
 */
internal class PhoneRecognizer(private val context: Context, private val own: OwnRecognizer?, private val sound: () -> Sound) : Recognizer {
    private enum class Way { OWN, ANDROID, CHOSEN }

    private val main = Handler(Looper.getMainLooper())
    private var recognizer: SpeechRecognizer? = null
    private var listening: AutoCloseable? = null
    private var tape: Tape? = null
    private var poured: ParcelFileDescriptor? = null
    private var ask = Recognizer.Ask(emptyList(), local = false, own = false, names = emptyList(), namesAnywhere = false)
    private var heard: Recognizer.Heard? = null

    /** The one that listens, and those to take after it. */
    private var ways = emptyList<Way>()
    private var languages = emptyList<String>()
    private var android = Languages.NONE
    private var owns = Languages.NONE
    private var finishing = false

    /** The part of the tape up to which all is understood, and the one where somebody stopped speaking. */
    private var understood = 0
    private var paused = 0
    private var running = ""

    /** Goes in a row that brought nothing but an error, or an end at once. */
    private var failures = 0
    private var began = 0L

    override fun start(ask: Recognizer.Ask, heard: Recognizer.Heard) {
        drop()
        this.ask = ask
        this.heard = heard
        finishing = false
        failures = 0
        understood = 0
        running = ""
        val own = own?.takeIf { ask.own && ask.local }
        // Before anything is asked: who presses the button speaks
        if (own != null || Build.VERSION.SDK_INT >= 33 && (takes(onDevice()) || takes(chosen()))) {
            var new: Tape? = null
            new = Tape(sound(), { main.post { if (tape === new) heard.level(it) } }) { main.post { if (tape === new) end("audio-capture") } }
            tape = new.also { it.roll() }
        }
        owns = Languages.NONE
        Languages.of(context) { all ->
            if (this.heard !== heard) return@of
            android = all
            if (own == null) return@of choose()
            own.languages(ask.languages) {
                if (this.heard !== heard) return@languages
                owns = it
                choose()
            }
        }
    }

    private fun choose() {
        val spoken = ask.languages.firstOrNull().orEmpty()
        val here = listOfNotNull(
            Way.OWN.takeIf { Languages.closest(spoken, owns.there) != null },
            // Whoever does not say what it knows is asked for it
            Way.ANDROID.takeIf { android === Languages.UNKNOWN || Languages.closest(spoken, android.there) != null },
        )
        ways = when {
            ask.local && here.isNotEmpty() -> here
            ask.local && (owns.all.isNotEmpty() || android !== Languages.NONE) -> return end("language-not-supported")
            SpeechRecognizer.isRecognitionAvailable(context) -> listOf(Way.CHOSEN)
            else -> return end("service-not-allowed")
        }
        begin()
    }

    /** With the first of [ways]. */
    private fun begin() {
        val way = ways.first()
        val spoken = ask.languages.firstOrNull().orEmpty()
        languages = when (way) {
            Way.OWN -> listOf(Languages.closest(spoken, owns.there)!!)
            Way.ANDROID -> ask.languages.mapNotNull { Languages.closest(it, android.there) }.distinct().ifEmpty { listOf(spoken) }.let { if (Build.VERSION.SDK_INT >= 34) it else it.take(1) }
            Way.CHOSEN -> listOf(Languages.closest(spoken, android.all) ?: spoken)
        }
        if (way != Way.OWN && !takes(if (way == Way.ANDROID) onDevice() else chosen())) {
            tape?.stop()
            tape = null
        }
        heard?.ready(way != Way.CHOSEN, languages)
        go()
    }

    /** This one does not do. The next begins with the sentence that it was in. */
    private fun next(error: String) {
        ways = ways.drop(1)
        if (ways.isEmpty() || finishing && tape == null) return end(error)
        if (tape == null) keepRunning() else running = ""
        failures = 0
        leave()
        begin()
    }

    private fun go() {
        began = SystemClock.elapsedRealtime()
        if (ways.first() == Way.OWN) {
            val from = understood
            val sound = tape!!.pour(from, OWN_FASTER)
            val go = OwnGo(from)
            listening = go
            go.of = own!!.listen(languages[0], sound, go)
            return
        }
        val new = try {
            if (ways.first() == Way.ANDROID && Build.VERSION.SDK_INT >= 31) SpeechRecognizer.createOnDeviceSpeechRecognizer(context) else SpeechRecognizer.createSpeechRecognizer(context)
        } catch (_: UnsupportedOperationException) {
            return next("network")
        }
        recognizer = new
        new.setRecognitionListener(Listener(new))
        new.startListening(intent())
    }

    private fun intent(): Intent {
        val local = ways.first() == Way.ANDROID
        val ask = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
        if (languages[0].isNotEmpty()) ask.putExtra(RecognizerIntent.EXTRA_LANGUAGE, languages[0])
        if (Build.VERSION.SDK_INT < 33) return ask
        // The other way of writing it, for quality, puts sentences together that are none
        ask.putExtra(RecognizerIntent.EXTRA_ENABLE_FORMATTING, RecognizerIntent.FORMATTING_OPTIMIZE_LATENCY)
        if (this.ask.names.isNotEmpty() && (local || this.ask.namesAnywhere)) ask.putStringArrayListExtra(RecognizerIntent.EXTRA_BIASING_STRINGS, ArrayList(this.ask.names))
        if (local && Build.VERSION.SDK_INT >= 34 && this.ask.languages.size > 1) {
            val all = ArrayList(this.ask.languages.mapNotNull { Languages.closest(it, android.all) }.distinct())
            ask.putExtra(RecognizerIntent.EXTRA_ENABLE_LANGUAGE_DETECTION, true).putStringArrayListExtra(RecognizerIntent.EXTRA_LANGUAGE_DETECTION_ALLOWED_LANGUAGES, all)
            if (languages.size > 1) ask.putExtra(RecognizerIntent.EXTRA_ENABLE_LANGUAGE_SWITCH, RecognizerIntent.LANGUAGE_SWITCH_QUICK_RESPONSE)
                .putStringArrayListExtra(RecognizerIntent.EXTRA_LANGUAGE_SWITCH_ALLOWED_LANGUAGES, ArrayList(languages))
        }
        val tape = tape ?: return ask
            .putExtra(RecognizerIntent.EXTRA_SEGMENTED_SESSION, RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, Ear.SILENCE + 5000)
        poured = tape.pour(understood, FASTER)
        return ask.putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE, poured)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_CHANNEL_COUNT, 1)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_SAMPLING_RATE, Sound.RATE)
            .putExtra(RecognizerIntent.EXTRA_SEGMENTED_SESSION, RecognizerIntent.EXTRA_AUDIO_SOURCE)
    }

    override fun finish() {
        if (heard == null || finishing) return
        finishing = true
        val tape = tape
        // The end of the sound is the end for one that is given it
        if (tape != null) tape.stop() else recognizer?.stopListening()
        // It was still asking what there is
        if (recognizer == null && tape == null) return end(null)
        main.postDelayed({ end(null) }, PATIENCE)
    }

    override fun drop() {
        heard = null
        main.removeCallbacksAndMessages(null)
        tape?.stop()
        tape = null
        leave()
    }

    private fun leave() {
        recognizer?.destroy()
        recognizer = null
        listening?.close()
        listening = null
        try {
            poured?.close()
        } catch (_: IOException) {
            // It is gone, which is all that is wanted
        }
        poured = null
    }

    private fun end(error: String?) {
        val to = heard ?: return
        keepRunning()
        drop()
        to.ended(error)
    }

    /** A recognizer that ends without its last word on it: what it had understood so far counts. */
    private fun keepRunning() {
        if (running.isNotBlank()) heard?.kept(running.trim())
        running = ""
    }

    private fun run(words: String) {
        if (words.isEmpty() || words == running) return
        running = words
        heard?.running(words)
    }

    /** [until]: the part of the tape after the last of them. */
    private fun keep(words: String, until: Int) {
        val all = words.ifEmpty { running }
        running = ""
        failures = 0
        understood = maxOf(understood, until)
        tape?.forget(understood)
        if (all.isNotEmpty()) heard?.kept(all)
    }

    /** This go is over, but nobody said that it should be: on with another. */
    private fun over() {
        if (finishing) return end(null)
        if (SystemClock.elapsedRealtime() - began > 1000) return again()
        if (++failures > MOST_FAILURES) next("network") else again(300L * failures)
    }

    private fun again(after: Long = 0) {
        leave()
        main.postDelayed({ if (heard != null) go() }, after)
    }

    /** One go of the app's own recognizer, which began with that part of the tape. */
    private inner class OwnGo(private val from: Int) : OwnRecognizer.Heard, AutoCloseable {
        var of: AutoCloseable? = null
        private fun current() = listening === this && heard != null

        override fun running(words: String) {
            if (current()) run(words.trim())
        }

        override fun kept(words: String, until: Long?) {
            if (!current()) return
            keep(words.trim(), tape?.let { if (until == null) it.poured else it.partAt(from, until) } ?: 0)
        }

        override fun over(failed: Boolean) {
            if (current()) if (failed) next("network") else over()
        }

        override fun close() {
            of?.close()
        }
    }

    private inner class Listener(private val of: SpeechRecognizer) : RecognitionListener {
        private fun current() = recognizer === of && heard != null
        private fun words(results: Bundle?) = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()?.trim().orEmpty()

        override fun onPartialResults(results: Bundle) {
            if (current()) run(words(results))
        }

        override fun onSegmentResults(results: Bundle) {
            if (current()) keep(words(results), paused)
        }

        override fun onEndOfSegmentedSession() {
            if (current()) over()
        }

        override fun onResults(results: Bundle) {
            if (!current()) return
            keep(words(results), paused)
            over()
        }

        override fun onEndOfSpeech() {
            if (current()) paused = tape?.poured ?: 0
        }

        override fun onLanguageDetection(results: Bundle) {
            if (!current() || Build.VERSION.SDK_INT < 34) return
            if (results.getInt(SpeechRecognizer.LANGUAGE_DETECTION_CONFIDENCE_LEVEL) < SpeechRecognizer.LANGUAGE_DETECTION_CONFIDENCE_LEVEL_HIGHLY_CONFIDENT) return
            val tag = results.getString(SpeechRecognizer.DETECTED_LANGUAGE) ?: return
            val wanted = ask.languages.firstOrNull { Languages.closest(it, listOf(tag)) != null } ?: return
            heard?.language(wanted, Languages.closest(tag, languages) != null)
        }

        // Some of them are only numbers to an older Android
        @SuppressLint("InlinedApi")
        override fun onError(error: Int) {
            if (!current()) return
            when (error) {
                // Only that nobody said anything
                SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> {
                    if (running.isEmpty()) understood = tape?.poured ?: 0
                    over()
                }
                SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> end("not-allowed")
                SpeechRecognizer.ERROR_AUDIO -> end("audio-capture")
                SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED, SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE -> next("language-not-supported")
                // What was said since the last pause is said to the next one once more
                else -> if (finishing || ++failures > MOST_FAILURES) next("network") else {
                    if (tape == null) keepRunning() else running = ""
                    again(300L * failures)
                }
            }
        }

        // Of one with a microphone of its own
        override fun onRmsChanged(rms: Float) {
            if (current() && tape == null) heard?.level(((rms + 2) / 12).coerceIn(0f, 1f))
        }

        override fun onReadyForSpeech(params: Bundle?) = Unit
        override fun onBeginningOfSpeech() = Unit
        override fun onBufferReceived(buffer: ByteArray?) = Unit
        override fun onEvent(type: Int, params: Bundle?) = Unit
    }

    /** Google's take the sound; so does the test's, which is in the app itself. */
    private fun takes(service: String?) = Build.VERSION.SDK_INT >= 33 && (service in GIVEN || service == context.packageName)

    /** Android tells nobody which one is on the phone itself, except by this. */
    @Suppress("DiscouragedApi")
    private fun onDevice(): String? {
        val id = Resources.getSystem().getIdentifier("config_defaultOnDeviceSpeechRecognitionService", "string", "android")
        return if (id == 0) null else packageOf(Resources.getSystem().getString(id))
    }

    private fun chosen(): String? = try {
        packageOf(Settings.Secure.getString(context.contentResolver, "voice_recognition_service"))
    } catch (_: SecurityException) {
        null
    }

    private fun packageOf(service: String?) = service?.let(ComponentName::unflattenFromString)?.packageName

    private companion object {
        val GIVEN = setOf("com.google.android.tts", "com.google.android.as", "com.google.android.googlequicksearchbox")
        const val MOST_FAILURES = 3

        /** For its last words. */
        const val PATIENCE = 2500L

        /** How fast sound comes that is late already. The app's own wants it as it is spoken, or nearly. */
        const val FASTER = 5.0
        const val OWN_FASTER = 1.4
    }
}
