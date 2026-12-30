package dev.pschmitt.tmuxharness.shell

import android.content.Context
import android.content.Intent
import android.icu.util.ULocale
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.speech.ModelDownloadListener
import android.speech.RecognitionSupport
import android.speech.RecognitionSupportCallback
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import androidx.annotation.RequiresApi

/**
 * The languages that a phone, or an app, writes down by itself.
 *
 * @property there now; [coming]: they are being fetched; [can]: they could be
 */
class Languages(val there: List<String>, val coming: List<String>, val can: List<String>) {
    /** Those it knows, or could. */
    val all get() = there + coming + can

    companion object {
        val NONE = Languages(emptyList(), emptyList(), emptyList())

        /** It should be able to, but does not say what. */
        val UNKNOWN = Languages(emptyList(), emptyList(), emptyList())
        private var known: Languages? = null
        private var asked = 0L

        /** The one of [all] for somebody who speaks [tag]: `en-DE` is in no list, but `en-US` will do. */
        fun closest(tag: String, all: Collection<String>): String? {
            all.firstOrNull { it.equals(tag, ignoreCase = true) }?.let { return it }
            val language = ULocale.forLanguageTag(tag).language
            val same = all.filter { ULocale.forLanguageTag(it).language == language }
            val usual = ULocale.addLikelySubtags(ULocale(language)).country
            return same.firstOrNull { ULocale.forLanguageTag(it).country == usual } ?: same.firstOrNull()
        }

        /** Whether this phone can write down speech without anybody's server. */
        fun works(context: Context) = Build.VERSION.SDK_INT >= 33 && try {
            SpeechRecognizer.isOnDeviceRecognitionAvailable(context)
        } catch (_: RuntimeException) {
            false
        }

        /** [fresh]: what was known a moment ago does not do. */
        fun of(context: Context, fresh: Boolean = false, then: (Languages) -> Unit) {
            if (!works(context) || Build.VERSION.SDK_INT < 33) return then(NONE)
            val now = System.nanoTime() / 1_000_000
            known?.takeIf { !fresh && now - asked < 60_000 }?.let { return then(it) }
            ask(context) {
                if (it !== UNKNOWN) known = it
                asked = now
                then(it)
            }
        }

        @RequiresApi(33)
        private fun ask(context: Context, then: (Languages) -> Unit) {
            val recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
            val main = Handler(Looper.getMainLooper())
            var over = false
            fun end(all: Languages) {
                if (over) return
                over = true
                main.removeCallbacksAndMessages(null)
                recognizer.destroy()
                then(all)
            }
            // One that says nothing must not hold up who speaks already
            main.postDelayed({ end(UNKNOWN) }, 1500)
            recognizer.checkRecognitionSupport(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH), context.mainExecutor, object : RecognitionSupportCallback {
                override fun onSupportResult(support: RecognitionSupport) {
                    val there = support.installedOnDeviceLanguages
                    val coming = support.pendingOnDeviceLanguages - there.toSet()
                    end(Languages(there, coming, support.supportedOnDeviceLanguages - there.toSet() - coming.toSet()).takeIf { it.all.isNotEmpty() } ?: NONE)
                }

                // Google's says so first, and has an answer all the same
                override fun onError(error: Int) = Unit
            })
        }

        /** Has Android fetch the model of a language. [then]: whenever there is something new to it. */
        fun fetch(context: Context, language: String, then: () -> Unit) {
            if (!works(context) || Build.VERSION.SDK_INT < 33) return
            val recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
            val what = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).putExtra(RecognizerIntent.EXTRA_LANGUAGE, language)
            known = null
            if (Build.VERSION.SDK_INT < 34) {
                recognizer.triggerModelDownload(what)
                Handler(Looper.getMainLooper()).postDelayed({
                    recognizer.destroy()
                    then()
                }, 3000)
                return
            }
            recognizer.triggerModelDownload(what, context.mainExecutor, object : ModelDownloadListener {
                override fun onProgress(percent: Int) = Unit
                override fun onScheduled() = then()
                override fun onSuccess() = end()
                override fun onError(error: Int) = end()

                private fun end() {
                    recognizer.destroy()
                    then()
                }
            })
        }
    }
}
