package dev.pschmitt.tmuxharness.shell

import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer

/** The phone's own speech recognition, which a WebView does not have. One utterance at a time, as in the browser. */
class Ear(private val context: Context, private val heard: (String) -> Unit, private val ended: (String?) -> Unit) {
    private var recognizer: SpeechRecognizer? = null

    fun start(language: String) {
        drop()
        val ask = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
        if (language.isNotEmpty()) ask.putExtra(RecognizerIntent.EXTRA_LANGUAGE, language)
        recognizer = SpeechRecognizer.createSpeechRecognizer(context).apply {
            setRecognitionListener(Listener())
            startListening(ask)
        }
    }

    /** What was said so far still arrives. */
    fun stop() {
        recognizer?.stopListening()
    }

    fun drop() {
        recognizer?.destroy()
        recognizer = null
    }

    private fun end(error: String?) {
        if (recognizer == null) return
        drop()
        ended(error)
    }

    private inner class Listener : RecognitionListener {
        override fun onPartialResults(results: Bundle) = tell(results)

        override fun onResults(results: Bundle) {
            tell(results)
            end(null)
        }

        override fun onError(error: Int) = end(
            when (error) {
                SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> "no-speech"
                SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "not-allowed"
                SpeechRecognizer.ERROR_AUDIO -> "audio-capture"
                else -> "network"
            },
        )

        private fun tell(results: Bundle) {
            val words = results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
            if (!words.isNullOrEmpty() && recognizer != null) heard(words)
        }

        override fun onReadyForSpeech(params: Bundle?) = Unit
        override fun onBeginningOfSpeech() = Unit
        override fun onRmsChanged(rms: Float) = Unit
        override fun onBufferReceived(buffer: ByteArray?) = Unit
        override fun onEndOfSpeech() = Unit
        override fun onEvent(type: Int, params: Bundle?) = Unit
    }

    companion object {
        fun works(context: Context) = SpeechRecognizer.isRecognitionAvailable(context)
    }
}
