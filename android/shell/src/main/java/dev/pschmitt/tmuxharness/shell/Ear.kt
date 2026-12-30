package dev.pschmitt.tmuxharness.shell

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.speech.SpeechRecognizer
import android.view.HapticFeedbackConstants
import android.view.View

/**
 * Writes down what is said for the page, which a WebView cannot: until it is told to stop, or nobody has said anything
 * for [SILENCE]. Other sound pauses meanwhile, and the screen stays on.
 */
class Ear(private val view: View, private val own: OwnRecognizer?, private val tell: (String) -> Unit) {
    private val main = Handler(Looper.getMainLooper())
    private val audio = view.context.getSystemService(AudioManager::class.java)
    private var recognizer: Recognizer? = null
    private var focus: AudioFocusRequest? = null
    private var kept = ""
    private var level = -1

    fun start(ask: Message.Listen) {
        drop()
        kept = ""
        level = -1
        view.keepScreenOn = true
        if (ask.quiet) hushOthers()
        val new = PhoneRecognizer(view.context, own) { sound(view.context, ask.headset) }
        recognizer = new
        new.start(ask.ask, Heard())
        listenOn()
    }

    /** What was said so far still arrives. */
    fun stop() {
        recognizer?.finish()
    }

    /** Nothing arrives any more. */
    fun drop() {
        recognizer?.drop() ?: return
        leave()
    }

    private fun leave() {
        recognizer = null
        main.removeCallbacksAndMessages(null)
        focus?.let(audio::abandonAudioFocusRequest)
        focus = null
        view.keepScreenOn = false
        feel(if (Build.VERSION.SDK_INT >= 30) HapticFeedbackConstants.GESTURE_END else HapticFeedbackConstants.VIRTUAL_KEY_RELEASE)
    }

    /** As the user has it in Android's own settings. */
    private fun feel(what: Int) = view.performHapticFeedback(what)

    private fun hushOthers() {
        val new = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ASSISTANT).setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
            // A call, say
            .setOnAudioFocusChangeListener({ if (it == AudioManager.AUDIOFOCUS_LOSS || it == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) stop() }, main)
            .build()
        if (audio.requestAudioFocus(new) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED) focus = new
    }

    private fun listenOn() {
        main.removeCallbacksAndMessages(null)
        main.postDelayed(::stop, SILENCE)
    }

    private inner class Heard : Recognizer.Heard {
        override fun ready(local: Boolean, languages: List<String>) {
            feel(if (Build.VERSION.SDK_INT >= 30) HapticFeedbackConstants.GESTURE_START else HapticFeedbackConstants.VIRTUAL_KEY)
            tell(Told.listening(local, languages))
        }

        override fun running(words: String) {
            listenOn()
            tell(Told.heard(with(words), kept.length))
        }

        override fun kept(words: String) {
            listenOn()
            kept = with(words)
            tell(Told.heard(kept, kept.length))
        }

        private fun with(words: String) = if (kept.isEmpty()) words else "$kept $words"
        override fun language(tag: String, known: Boolean) = tell(Told.language(tag, known))

        override fun level(level: Float) {
            val now = (level * 50).toInt() * 2
            if (now == this@Ear.level) return
            this@Ear.level = now
            tell(Told.level(now))
        }

        override fun ended(error: String?) {
            leave()
            tell(Told.heardAll(error ?: "no-speech".takeIf { kept.isEmpty() }))
        }
    }

    companion object {
        /** In ms: then nobody is speaking any more. */
        const val SILENCE = 20_000L

        /** Where the sound comes from; a test has some of its own. */
        var sound: (Context, Boolean) -> Sound = ::Microphone

        fun works(context: Context) = SpeechRecognizer.isRecognitionAvailable(context) || Languages.works(context)
    }
}
