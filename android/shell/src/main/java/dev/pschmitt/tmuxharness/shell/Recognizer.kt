package dev.pschmitt.tmuxharness.shell

/**
 * Turns speech into text, until it is told to stop: pauses are none of its ends. The phone's own is
 * [PhoneRecognizer]; one that sends the [Sound] elsewhere would be another. All of it on the main thread.
 */
interface Recognizer {
    /**
     * @property languages the first is spoken now, the others in turn, if the recognizer can do that
     * @property local on the phone itself, wherever that can be; the other one is never taken instead of it then
     * @property own also with the app's own recognizer
     * @property names that may be said; [namesAnywhere]: also a recognizer that is not on the phone may know them
     */
    data class Ask(val languages: List<String>, val local: Boolean, val own: Boolean, val names: List<String>, val namesAnywhere: Boolean)

    interface Heard {
        /** It listens, perhaps with another one than before. [local]: on the phone. [languages]: those that it goes between by itself, or the only one. */
        fun ready(local: Boolean, languages: List<String>)

        /** What was said since [kept], as it is understood so far. */
        fun running(words: String)

        /** These words stay as they are. */
        fun kept(words: String)

        /** This language is spoken. Not [known]: it cannot write that one down as it is. */
        fun language(tag: String, known: Boolean)

        /** How loud it is, from 0 to 1. */
        fun level(level: Float)

        /** Nothing more comes. [error]: as the browser's own speech recognition names them. */
        fun ended(error: String?)
    }

    fun start(ask: Ask, heard: Heard)

    /** What was said so far still arrives, and then the end. */
    fun finish()

    /** Nothing arrives any more, not even an end. */
    fun drop()
}
