package dev.pschmitt.tmuxharness.shell

import android.os.ParcelFileDescriptor

/**
 * A recognizer that an app brings along, for what cannot be in this library, by its licence say. It works on the phone
 * itself, and is asked before Android's own. All of it on the main thread.
 */
interface OwnRecognizer {
    /** As the page names it. */
    val name: String

    /** What it can do with [wanted]; [then] is called once, also when nobody answers. */
    fun languages(wanted: List<String>, then: (Languages) -> Unit)

    /** Gets what it needs for that language, as the user wants it. [then]: whenever there is something new to it. */
    fun fetch(language: String, then: () -> Unit)

    /**
     * Writes down what is in [sound], until that ends: see [Sound]. It comes as it is spoken, but a little faster while
     * it catches up. Closing the result ends it at once, and nothing more is heard.
     */
    fun listen(language: String, sound: ParcelFileDescriptor, heard: Heard): AutoCloseable

    interface Heard {
        /** What was said since [kept], as it is understood so far. */
        fun running(words: String)

        /** These words stay. [until]: where they end, in ms from the beginning of the sound; null: it does not know. */
        fun kept(words: String, until: Long?)

        /** Nothing more comes. [failed]: though there may be more to hear. */
        fun over(failed: Boolean)
    }
}
