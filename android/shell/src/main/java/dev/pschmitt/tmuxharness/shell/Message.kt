package dev.pschmitt.tmuxharness.shell

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/** What the page may say to the app (`lib/native.svelte.ts`). Anything else is dropped. */
sealed interface Message {
    /** It is there, and can be told things. [draws]: it says [Drawn] too, which older pages do not. */
    data class Ready(val draws: Boolean) : Message

    /** There is something to look at: a list, a conversation, a terminal, or why there is none. */
    data object Drawn : Message

    /** Text is selected that it can quote. */
    data class Quotable(val on: Boolean) : Message

    /** A finger from the left edge would open its sidebar. */
    data class Edge(val on: Boolean) : Message

    /** A prompt has the focus that takes images; [to]: its conversation. Null: nothing has it that does. */
    data class Takes(val to: String?) : Message

    /** The colour of the system's bars, and the page's accent, which older pages do not tell. */
    data class Look(val color: Int, val dark: Boolean, val act: Int?) : Message

    /** Its answer to [Told.back]: whether it closed something. */
    data class Back(val taken: Boolean) : Message

    /**
     * Write down what is said. Pages from before there was more to it tell only the language.
     *
     * @property quiet other sound pauses
     * @property headset the microphone of a connected headset, not the phone's
     */
    data class Listen(val ask: Recognizer.Ask, val quiet: Boolean, val headset: Boolean) : Message

    /** Which languages can the phone write down by itself, those in [wanted] above all? [Told.languages] answers, now and when that changes. */
    data class Languages(val wanted: List<String>) : Message

    /** Fetch the model of this language, for Android's recognizer or for the app's [own]. */
    data class Fetch(val language: String, val own: Boolean) : Message

    /** Enough. `drop`: forget what was said. */
    data class Hush(val drop: Boolean) : Message

    /** Notifications while the app is closed. */
    data class Bell(val on: Boolean) : Message

    /** A terminal is shown, or not any more. */
    data class Awake(val on: Boolean) : Message

    /** Its answer to [Told.busy]: something is open that would be lost with the page. */
    data class Busy(val on: Boolean) : Message

    /** Show the app's own settings. */
    data object Options : Message

    /** The latest conversations, for the launcher and for sharing. */
    data class Talks(val all: List<Named>) : Message

    data class Named(val id: String, val title: String)

    /** So many prompts are in the page that have not reached their agent. */
    data class Waiting(val prompts: Int) : Message

    /** The terminal of a tmux window is wanted. [host]: the gateway's name of it, empty for its own; [window]: tmux's id. */
    data class Terminal(val host: String, val window: String) : Message

    /** The file of a font that the app's settings name is wanted. */
    data class Font(val of: Use) : Message

    enum class Use(val word: String) { Chat("chat"), Panels("panels") }

    /** A swipe over a conversation that is the app's. */
    data class Swiped(val right: Boolean) : Message

    companion object {
        fun parse(text: String?): Message? {
            if (text == null || text.length > 4096) return null
            return try {
                val json = JSONObject(text)
                when (json.getString("type")) {
                    "ready" -> Ready(json.optBoolean("draws"))
                    "drawn" -> Drawn
                    "quotable" -> Quotable(json.getBoolean("on"))
                    "edge" -> Edge(json.getBoolean("on"))
                    "takes" -> Takes(json.getString("to").takeIf { it.length in 1..300 && it.none(Char::isISOControl) })
                    "look" -> color(json.getString("color"))?.let { Look(it, luminance(it) < 0.5, color(json.optString("act"))) }
                    "back" -> Back(json.getBoolean("taken"))
                    "listen" -> listen(json)
                    "languages" -> Languages(json.tags("wanted"))
                    "fetch" -> tag(json.getString("language"))?.let { Fetch(it, json.optBoolean("own")) }
                    "hush" -> Hush(json.getBoolean("drop"))
                    "bell" -> Bell(json.getBoolean("on"))
                    "awake" -> Awake(json.getBoolean("on"))
                    "busy" -> Busy(json.getBoolean("on"))
                    "options" -> Options
                    "waiting" -> Waiting(json.getInt("prompts"))
                    "terminal" -> Terminal(json.getString("host"), json.getString("window")).takeIf { it.host.length <= 253 && it.host.none(Char::isISOControl) && it.window.matches(Regex("@[0-9]{1,9}")) }
                    "font" -> json.getString("of").let { of -> Use.entries.find { it.word == of } }?.let(::Font)
                    "swipe" -> Swiped(json.getBoolean("right"))
                    "talks" -> talks(json.getJSONArray("all"))
                    else -> null
                }
            } catch (_: JSONException) {
                null
            }
        }

        private fun tag(text: String) = text.takeIf { it.matches(Regex("[A-Za-z0-9-]{2,35}")) }

        private fun JSONObject.all(name: String) = optJSONArray(name)?.let { all -> (0 until all.length()).map(all::getString) }.orEmpty()
        private fun JSONObject.tags(name: String) = all(name).mapNotNull(::tag).distinct().take(4)

        private fun listen(json: JSONObject): Listen {
            val languages = (listOfNotNull(tag(json.getString("language"))) + json.tags("languages")).distinct().take(4)
            val names = json.all("names").filter { it.length in 2..60 && it.none(Char::isISOControl) }.take(60)
            return Listen(Recognizer.Ask(languages, json.optBoolean("local"), json.optBoolean("own"), names, json.optBoolean("anywhere")), json.optBoolean("quiet"), json.optBoolean("headset"))
        }

        private fun talks(all: JSONArray) = Talks(
            (0 until minOf(all.length(), 4)).map { all.getJSONObject(it) }
                .map { Named(it.getString("id"), it.getString("title").filterNot(Char::isISOControl).trim()) }
                .filter { it.id.length in 1..300 && it.id.none(Char::isISOControl) && it.title.isNotEmpty() },
        )

        private fun color(text: String): Int? =
            Regex("#([0-9a-fA-F]{6})").matchEntire(text)?.let { it.groupValues[1].toInt(16) or (0xff shl 24) }

        private fun luminance(color: Int): Double =
            (0.299 * (color shr 16 and 0xff) + 0.587 * (color shr 8 and 0xff) + 0.114 * (color and 0xff)) / 255
    }
}

/** What the app says to the page. */
object Told {
    /** What the app can do, and what its settings say. */
    fun app(listens: Boolean, files: Boolean, around: Around) = say(
        "app",
        "listens" to listens,
        // The page itself may use the microphone
        "records" to true,
        "files" to files,
        "options" to around.options,
        "bell" to around.notes,
        "rings" to around.rings,
        "terminals" to around.terminals,
        "wishes" to around.wishes?.let(::JSONObject),
    )

    /** Of [Message.Terminal]: whether the app shows it. */
    fun terminal(taken: Boolean) = say("terminal", "taken" to taken)

    /** Of [Message.Font]: the file's name, and its bytes come next; null: there is none. */
    fun font(of: Message.Use, name: String?) = say("font", "of" to of.word, "name" to name)

    /** Open the list of conversations. */
    fun menu() = say("menu")

    /** Of [Message.Bell]: how it is now, and what went wrong. */
    fun bell(on: Boolean, problem: String?) = say("bell", "on" to on, "problem" to problem)

    /** Open this conversation; null: the dialog for a new one. */
    fun open(id: String?) = say("open", "id" to id)
    fun quote() = say("quote")
    fun back() = say("back")
    fun busy() = say("busy")

    /** Of [Message.Listen]: it does. [local]: on the phone. [languages]: those that are understood in turn. */
    fun listening(local: Boolean, languages: List<String>) = say("listening", "local" to local, "languages" to JSONArray(languages))

    /** All that was heard; the first [kept] characters stay as they are. */
    fun heard(words: String, kept: Int) = say("heard", "words" to words, "kept" to kept)

    /** How loud it is, up to 100. */
    fun level(level: Int) = say("level", "level" to level)

    /** This one is spoken; not [known]: it is not among those that are understood. */
    fun language(tag: String, known: Boolean) = say("language", "language" to tag, "known" to known)

    /** Of [Message.Languages]: what Android does on the phone, and what the app's own recognizer does. */
    fun languages(android: Languages, name: String?, own: Languages): String {
        fun JSONObject.put(all: Languages) = put("there", JSONArray(all.there)).put("coming", JSONArray(all.coming)).put("can", JSONArray(all.can))
        val said = JSONObject().put("type", "languages").put("works", android !== Languages.NONE).put(android)
        if (name != null) said.put("own", JSONObject().put("name", name).put(own))
        return said.toString()
    }

    /** Of [Message.Listen]; `error`: as the browser's own speech recognition names them. */
    fun heardAll(error: String?) = say("silence", "error" to error)

    /** The files follow, one message each and in this order. [to]: the conversation it was shared with, if that is known. */
    fun shared(text: String, files: List<Shared.File>, to: String? = null) = say(
        "shared",
        "to" to to,
        "text" to text,
        "files" to named(files),
    )

    /** Images from the keyboard or the clipboard for the prompt of this conversation. The files follow as in [shared]. */
    fun pasted(to: String, files: List<Shared.File>) = say("pasted", "to" to to, "files" to named(files))

    private fun named(files: List<Shared.File>) = JSONArray(files.map { JSONObject(mapOf("name" to it.name, "type" to it.type)) })

    private fun say(type: String, vararg more: Pair<String, Any?>) =
        JSONObject(mapOf("type" to type) + more.filter { it.second != null }).toString()
}
