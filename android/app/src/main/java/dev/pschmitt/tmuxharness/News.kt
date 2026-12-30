package dev.pschmitt.tmuxharness

import org.json.JSONArray
import org.json.JSONObject

/** One conversation, as far as somebody who is not looking at it wants to know. [id] is the page's: `HOST/ID`, or `ID` on the gateway's own host. */
data class Talk(
    val id: String,
    val title: String,
    val state: String,
    val said: String,
    val dialog: Question? = null,
    /** When this state began, by the clock of its host. */
    val since: Long = 0,
    val work: Work? = null,
) {
    val asks get() = state == "waiting" || state == "error"

    /** What it is told of for: while that stays the same, nobody is told again. */
    val mark get() = "$state ${dialog?.id?.takeIf { state == "waiting" } ?: since}"
}

/** What an agent asks. [allow] and [deny] are there only if the text says all that they are about. */
data class Question(val id: String?, val text: String, val allow: String?, val deny: String?)

/** The state that `/app/v1/stream` sends the changes of (docs/app-api.md, "News"). */
class News {
    private class Host {
        val panes = LinkedHashMap<String, JSONObject>()
        var label = ""
        var link = ""
    }

    private val hosts = LinkedHashMap<String, Host>()

    /** Where it is, to go on from there with the next connection. */
    var at = ""
        private set

    fun take(message: JSONObject) {
        at = message.optString("at", at)
        for (said in message.optJSONArray("hosts").objects()) {
            val name = said.optString("host")
            if (said.optBoolean("full")) hosts.remove(name)
            val host = hosts.getOrPut(name, ::Host)
            host.label = said.optString("label", host.label)
            host.link = said.optString("link", host.link)
            for (gone in said.optJSONArray("gone").strings()) host.panes.remove(gone)
            for (session in said.optJSONArray("sessions").objects()) {
                val pane = session.optString("paneId")
                if (session.optBoolean("new")) host.panes.remove(pane)
                val known = host.panes.getOrPut(pane, ::JSONObject)
                for (key in session.optJSONArray("unset").strings()) known.remove(key)
                val set = session.optJSONObject("set") ?: continue
                for (key in set.keys()) known.put(key, set.get(key))
            }
        }
    }

    /** Nobody tells of their changes any more. */
    fun forgetSteps() = hosts.values.forEach { host -> host.panes.values.forEach { it.remove("step") } }

    /** The hosts whose conversations are not known at the moment, or only as they were. */
    fun away(): Set<String> = hosts.filterValues { it.link != "live" }.keys

    fun talks(): List<Talk> = hosts.flatMap { (name, host) ->
        host.panes.values.mapNotNull { session ->
            val id = session.words("id") ?: return@mapNotNull null
            val title = session.words("title") ?: session.words("windowName") ?: "An agent"
            Talk(
                id = if (name.isEmpty()) id else "$name/$id",
                title = if (hosts.size > 1 && host.label.isNotEmpty()) "${title.cut(70)} on ${host.label}" else title.cut(80),
                state = session.optString("state"),
                // The user's own prompt is no news to them
                said = session.words("lastSnippet")?.takeUnless { it.startsWith("You: ") }.orEmpty().cut(200),
                dialog = session.optJSONObject("dialog")?.let(::question),
                since = session.optLong("since"),
                work = workOf(session),
            )
        }
    }
}

/** As the gateway does it for a browser (`verdicts` in push.rs): Allow and Deny only for a question that is shown in full. */
fun question(dialog: JSONObject): Question {
    val id = dialog.words("id")
    val detail = dialog.optJSONArray("detail").strings()
    val short = Question(id, (dialog.words("question") ?: "Needs input").cut(200), null, null)
    if (id == null || dialog.optJSONArray("questions").objects().isNotEmpty() || dialog.words("warning") != null) return short
    if (detail.isEmpty() || detail.size > 5 || detail.sumOf { it.length } > 240 || detail.any { '…' in it }) return short
    val options = dialog.optJSONArray("options").objects()
    val yes = options.firstOrNull()?.takeIf { it.says("yes", "allow", "approve", "accept") } ?: return short
    val no = options.firstOrNull { it.says("no", "deny", "reject", "decline") } ?: return short
    val (allow, deny) = (yes.words("key") ?: return short) to (no.words("key") ?: return short)
    return Question(id, (listOfNotNull(dialog.words("title")?.cut(60)) + detail).joinToString("\n"), "option:$allow", "option:$deny")
}

private fun JSONObject.says(vararg words: String): Boolean {
    val first = optString("label").takeWhile { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' }
    return words.any { it.equals(first, ignoreCase = true) }
}

internal fun JSONObject.words(key: String): String? = if (isNull(key)) null else optString(key).takeIf(String::isNotBlank)

internal fun String.cut(most: Int) = if (length <= most) this else take(most - 1).trimEnd() + "…"

internal fun JSONArray?.objects(): List<JSONObject> = this?.let { all -> (0 until all.length()).mapNotNull(all::optJSONObject) }.orEmpty()

private fun JSONArray?.strings(): List<String> = this?.let { all -> (0 until all.length()).map(all::optString) }.orEmpty()

/** Decides what is worth a notification, and when one is over. [known]: what it knew when the app was ended. */
class Bell(known: Map<String, String>?) {
    private val marks = LinkedHashMap(known.orEmpty())
    private var fresh = known == null

    /** Those that rang, and what they said then. */
    private val rang = HashMap<String, String>()

    /** [more]: rang before, and says something else now. */
    class Changes(val ring: List<Talk>, val over: List<String>, val more: List<Talk>)

    /** [away]: hosts of which it is not known what became of their conversations. */
    fun hear(talks: List<Talk>, away: Set<String> = emptySet()): Changes {
        val ring = talks.filter { talk ->
            val was = marks[talk.id]
            if (was == null) !fresh && talk.asks else was != talk.mark && (talk.asks || talk.state == "done" && worked(was, talk))
        }
        val now = marks.filterKeys { it.substringBefore('/', "") in away } + talks.associate { it.id to it.mark }
        val over = marks.keys.filter { now[it] != marks[it] } - ring.map(Talk::id).toSet()
        // An answer often comes a moment after the news that the agent is done
        val more = talks.filter { talk -> marks[talk.id] == talk.mark && rang[talk.id].let { it != null && it != talk.said } }
        over.forEach(rang::remove)
        (ring + more).forEach { rang[it.id] = it.said }
        marks.clear()
        marks.putAll(now)
        fresh = false
        return Changes(ring, over, more)
    }

    /** A short turn is over before anybody hears of its beginning: then only the time tells of it. */
    private fun worked(was: String, talk: Talk): Boolean {
        val (state, since) = was.split(' ', limit = 2).let { it[0] to it.getOrNull(1)?.toLongOrNull() }
        return state == "working" || talk.since > (since ?: 0)
    }

    fun known(): Map<String, String> = marks
}
