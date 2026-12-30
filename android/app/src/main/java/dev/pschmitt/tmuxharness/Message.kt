package dev.pschmitt.tmuxharness

import org.json.JSONException
import org.json.JSONObject

/** What the page may say to the app (`web/src/lib/app.svelte.ts`). Anything else is dropped. */
sealed interface Message {
    /** It is there, and can be told things. */
    data object Ready : Message

    /** Text is selected that it can quote. */
    data class Quotable(val on: Boolean) : Message

    /** A finger from the left edge would open its sidebar. */
    data class Edge(val on: Boolean) : Message

    /** The colour of the system's bars. */
    data class Look(val color: Int, val dark: Boolean) : Message

    /** Its answer to [Told.back]: whether it closed something. */
    data class Back(val taken: Boolean) : Message

    /** Write down what is said, in this language. */
    data class Listen(val language: String) : Message

    /** Enough. `drop`: forget what was said. */
    data class Hush(val drop: Boolean) : Message

    companion object {
        fun parse(text: String?): Message? {
            if (text == null || text.length > 1024) return null
            return try {
                val json = JSONObject(text)
                when (json.getString("type")) {
                    "ready" -> Ready
                    "quotable" -> Quotable(json.getBoolean("on"))
                    "edge" -> Edge(json.getBoolean("on"))
                    "look" -> color(json.getString("color"))?.let { Look(it, luminance(it) < 0.5) }
                    "back" -> Back(json.getBoolean("taken"))
                    "listen" -> Listen(json.getString("language").takeIf { it.matches(Regex("[A-Za-z0-9-]{2,35}")) } ?: "")
                    "hush" -> Hush(json.getBoolean("drop"))
                    else -> null
                }
            } catch (_: JSONException) {
                null
            }
        }

        private fun color(text: String): Int? =
            Regex("#([0-9a-fA-F]{6})").matchEntire(text)?.let { it.groupValues[1].toInt(16) or (0xff shl 24) }

        private fun luminance(color: Int): Double =
            (0.299 * (color shr 16 and 0xff) + 0.587 * (color shr 8 and 0xff) + 0.114 * (color and 0xff)) / 255
    }
}

/** What the app says to the page. */
object Told {
    fun app(listens: Boolean, files: Boolean) = say("app", "listens" to listens, "files" to files)
    fun quote() = say("quote")
    fun back() = say("back")
    fun heard(words: String) = say("heard", "words" to words)

    /** Of [Message.Listen]; `error`: as the browser's own speech recognition names them. */
    fun heardAll(error: String?) = say("silence", "error" to error)

    /** The files follow, one message each and in this order. */
    fun shared(text: String, files: List<Shared.File>) = say(
        "shared",
        "text" to text,
        "files" to org.json.JSONArray(files.map { JSONObject(mapOf("name" to it.name, "type" to it.type)) }),
    )

    private fun say(type: String, vararg more: Pair<String, Any?>) =
        JSONObject(mapOf("type" to type) + more.filter { it.second != null }).toString()
}
