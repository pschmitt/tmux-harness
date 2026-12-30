package dev.pschmitt.tmuxharness.shell

/** The app that a [HarnessShell] is in: what it is asked, and what it is told. Nothing here goes to a shell or a file. */
abstract class Around {
    /** As which app the gateway knows it. */
    abstract val client: SignIn.Client

    /** Attaching: the shell's own sheet instead of Android's chooser. */
    open val sheet get() = true

    /** A swipe from the left edge may be the page's. */
    open val edge get() = true

    /** The app has settings of its own, to which the page can lead. */
    open val options get() = true

    /** Its notifications are on. */
    open val notes get() = false

    /** It tells of all agents by itself, also while the page is in front: the page does not ring then. */
    open val rings get() = false

    /** It has terminals of its own: see [terminal]. */
    open val terminals get() = false

    /** What the app's own settings say of the page's look, as JSON: `lib/wishes.svelte.ts`. */
    open val wishes: String? get() = null

    /** The font file that the wishes call `own`, for conversations or for panels. Not called on the main thread. */
    open fun font(of: Message.Use): Font? = null

    class Font(val name: String, val bytes: ByteArray)

    /** A swipe over a conversation for which the wishes say `app`: a finger that went to the right, or to the left. */
    open fun swiped(right: Boolean) = Unit

    /** A recognizer for speech that Android does not have. */
    open val voice: OwnRecognizer? get() = null

    /** The second button of the panel for problems. */
    open val other: String? get() = null

    open fun other() = Unit

    /** The page shows this address now. */
    open fun at(url: String) = Unit
    open fun look(look: Message.Look) = Unit

    /** A terminal is shown in the page, or not any more. */
    open fun awake(on: Boolean) = Unit

    /** Notifications are wanted, or not; [HarnessShell.tellBell] answers. */
    open fun bell(on: Boolean) = Unit
    open fun options() = Unit
    open fun talks(all: List<Message.Named>) = Unit

    /** Shows the app's own terminal of a tmux window; false: it has none, and the page shows its own. [host]: the gateway's name, empty for its own. */
    open fun terminal(host: String, window: String) = false
    open fun signedOut() = Unit

    /** So many prompts wait in the page, which sends them as long as it is there. */
    open fun waiting(prompts: Int) = Unit

    /** Back, and there is nothing left to go back to. */
    abstract fun leave()

    /** Android ended the page's process: a new shell has to take the place of this one. */
    abstract fun gone()
}
