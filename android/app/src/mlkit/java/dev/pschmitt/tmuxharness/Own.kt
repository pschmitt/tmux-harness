package dev.pschmitt.tmuxharness

import android.os.ParcelFileDescriptor
import android.util.Log
import com.google.mlkit.genai.common.DownloadStatus
import com.google.mlkit.genai.common.FeatureStatus
import com.google.mlkit.genai.common.audio.AudioSource
import com.google.mlkit.genai.speechrecognition.SpeechRecognition
import com.google.mlkit.genai.speechrecognition.SpeechRecognizer
import com.google.mlkit.genai.speechrecognition.SpeechRecognizerOptions
import com.google.mlkit.genai.speechrecognition.SpeechRecognizerResponse
import com.google.mlkit.genai.speechrecognition.speechRecognizerOptions
import com.google.mlkit.genai.speechrecognition.speechRecognizerRequest
import dev.pschmitt.tmuxharness.shell.Languages
import dev.pschmitt.tmuxharness.shell.OwnRecognizer
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** Made only when somebody speaks, or looks at the settings for it. */
internal val ownRecognizer: OwnRecognizer? by lazy(LazyThreadSafetyMode.NONE) { GeminiRecognizer() }

/**
 * Gemini Nano, which few phones have (Pixel 10 and newer), by Google's ML Kit. What is said stays on the phone; Google
 * gets figures about the use of the library. Its smaller model is Android's own recognizer, for which nobody needs it.
 */
private class GeminiRecognizer : OwnRecognizer {
    override val name = "Gemini Nano"
    private val scope = MainScope()

    /** What was found out, by language, and when: asking takes a while, and who presses the button speaks already. */
    private val known = mutableMapOf<String, Pair<Int, Long>>()

    /** Null: Google's library does not work here at all. Android's recognizer listens then. */
    private fun client(language: String): SpeechRecognizer? = try {
        SpeechRecognition.getClient(speechRecognizerOptions {
            locale = Locale.forLanguageTag(language)
            preferredMode = SpeechRecognizerOptions.Mode.MODE_ADVANCED
        })
    } catch (broken: RuntimeException) {
        Log.w("GeminiRecognizer", "ML Kit does not start", broken)
        null
    }

    override fun languages(wanted: List<String>, then: (Languages) -> Unit) {
        scope.launch {
            val all = wanted.mapNotNull { Languages.closest(it, LANGUAGES) }.distinct().map { it to async { status(it) } }.map { (tag, status) -> tag to status.await() }
            fun those(status: Int) = all.filter { it.second == status }.map { it.first }
            then(Languages(those(FeatureStatus.AVAILABLE), those(FeatureStatus.DOWNLOADING), those(FeatureStatus.DOWNLOADABLE)))
        }
    }

    private suspend fun status(language: String): Int {
        val now = System.nanoTime() / 1_000_000
        known[language]?.let { (status, at) -> if (now - at < FRESH) return status }
        val client = client(language) ?: return FeatureStatus.UNAVAILABLE
        return try {
            val status = withTimeoutOrNull(PATIENCE) { client.checkStatus() } ?: return FeatureStatus.UNAVAILABLE
            // The others change while one waits for them
            if (status == FeatureStatus.AVAILABLE || status == FeatureStatus.UNAVAILABLE) known[language] = status to now
            status
        } catch (stopped: CancellationException) {
            throw stopped
        } catch (_: Exception) {
            FeatureStatus.UNAVAILABLE
        } finally {
            client.close()
        }
    }

    override fun fetch(language: String, then: () -> Unit) {
        val client = client(language) ?: return then()
        known.remove(language)
        scope.launch {
            try {
                client.download().collect { if (it !is DownloadStatus.DownloadProgress) then() }
            } catch (stopped: CancellationException) {
                throw stopped
            } catch (_: Exception) {
                then()
            } finally {
                client.close()
            }
        }
    }

    override fun listen(language: String, sound: ParcelFileDescriptor, heard: OwnRecognizer.Heard): AutoCloseable {
        val client = client(language)
        if (client == null) {
            // Not before the caller has what it can close
            val told = scope.launch { heard.over(failed = true) }
            return AutoCloseable { told.cancel() }
        }
        val source = AudioSource.fromPfd(sound, AudioSource.Mode.STREAMING)
        val job = scope.launch { heard.over(failed = !hear(client, source, heard)) }
        job.invokeOnCompletion {
            source.close()
            client.close()
        }
        return AutoCloseable { job.cancel() }
    }

    /** False: it failed, as when the phone had too much of it, or something else uses it. */
    private suspend fun hear(client: SpeechRecognizer, source: AudioSource, heard: OwnRecognizer.Heard): Boolean {
        var well = true
        try {
            client.startRecognition(speechRecognizerRequest {
                audioSource = source
                recognitionOptions { enableWordTiming = true }
            }).collect {
                when (it) {
                    is SpeechRecognizerResponse.PartialTextResponse -> heard.running(it.text)
                    is SpeechRecognizerResponse.FinalTextResponse -> heard.kept(it.text, it.wordTimings.lastOrNull()?.let { last -> last.timestampMs + LAST_WORD })
                    is SpeechRecognizerResponse.ErrorResponse -> well = false
                    else -> Unit
                }
            }
        } catch (stopped: CancellationException) {
            throw stopped
        } catch (_: Exception) {
            well = false
        }
        return well
    }

    private companion object {
        /** All in ms. */
        const val PATIENCE = 1200L
        const val FRESH = 60_000L

        /** A word begins at its time. */
        const val LAST_WORD = 600L

        /** developers.google.com/ml-kit/genai/speech-recognition/android */
        val LANGUAGES = listOf(
            "ar-SA", "cmn-Hans-CN", "cmn-Hant-TW", "da-DK", "de-DE", "en-US", "es-ES", "fr-FR", "hi-IN", "id-ID", "it-IT",
            "ja-JP", "ko-KR", "nl-NL", "pl-PL", "pt-PT", "ru-RU", "sv-SE", "th-TH", "tr-TR", "vi-VN",
        )
    }
}
