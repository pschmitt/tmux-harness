package dev.pschmitt.tmuxharness

import org.json.JSONObject

/** What an agent does right now. [name] and [color] are those of its settings, [step] is worded as in the page. */
data class Work(val agent: String, val name: String, val color: String?, val step: String?, val progress: Progress?, val moves: Boolean = false)

/** How far it is, and only where somebody knows: [done] of [of]. */
data class Progress(val done: Int, val of: Int, val what: What) {
    enum class What { STEPS, AGENTS, PERCENT }

    /** For the few letters beside the clock. */
    val short get() = if (what == What.PERCENT) "$done%" else "$done/$of"
}

/** Null: it is not at work. A move to another computer counts while something is moved, whatever the agent does. */
fun workOf(session: JSONObject): Work? {
    val move = session.optJSONObject("moving")?.takeIf { it.optString("phase") in MOVES }
    val works = session.optString("state") == "working"
    if (move == null && !works) return null
    val agent = session.optString("agent")
    val panel = session.optJSONArray("panels").objects().firstOrNull { it.optString("kind") == "progress" && it.optBoolean("running") && steps(it).size > 1 }
    val step = session.optJSONObject("step")
    return Work(
        agent = agent,
        name = session.words("label") ?: NAMES[agent] ?: "Agent",
        color = session.words("color"),
        step = when {
            move != null -> "Moving to ${move.words("to") ?: "another computer"}"
            step != null -> stepOf(step.optString("name"), step.optString("summary"))
            // Between two calls the panel still tells what it is about
            panel != null -> current(panel)
            else -> null
        }?.cut(160),
        progress = when {
            move != null -> moved(move)
            panel != null -> Progress(steps(panel).count { !it.isNull("endedAt") }, steps(panel).size, Progress.What.STEPS)
            else -> agents(session)
        },
        moves = move != null,
    )
}

private val MOVES = setOf("copying", "cloning", "starting", "closing")
private val NAMES = mapOf("claude" to "Claude", "codex" to "Codex", "opencode" to "OpenCode", "agy" to "Antigravity")

private fun steps(panel: JSONObject) = panel.optJSONObject("progress")?.optJSONArray("steps").objects()

private fun current(panel: JSONObject): String? {
    val progress = panel.optJSONObject("progress") ?: return null
    return if (progress.isNull("current")) null else steps(panel).getOrNull(progress.optInt("current"))?.words("label")
}

/** Only the copy says how much there is of it. */
private fun moved(move: JSONObject): Progress? {
    val total = move.optLong("total")
    if (move.optString("phase") != "copying" || total <= 0) return null
    return Progress((move.optLong("bytes") * 100 / total).toInt().coerceIn(0, 100), 100, Progress.What.PERCENT)
}

/** The agents that it started in this turn, if there are several. */
private fun agents(session: JSONObject): Progress? {
    val since = session.optLong("since") * 1000
    val all = session.optJSONArray("tasks").objects().filter { it.optString("kind") == "agent" && (it.optString("status") == "running" || it.optLong("startedAt") >= since) }
    val run = all.count { it.optString("status") == "running" }
    return if (run == 0 || all.size < 2) null else Progress(all.size - run, all.size, Progress.What.AGENTS)
}

/** A step as the page's start page has it (`label` in lib/work.ts), without the input, which the stream does not have. */
fun stepOf(name: String, summary: String): String? {
    val said = brief(name, summary).trim()
    val kind = name.lowercase()
    if (said.isNotEmpty() && said.none(Char::isWhitespace)) {
        val file = said.trimEnd('/').substringAfterLast('/').ifEmpty { said }
        if (kind in READS) return "Read $file"
        if (kind in EDITS) return "Wrote $file"
    }
    return said.ifEmpty { Regex("mcp__.+?__(.+)").matchEntire(name)?.groupValues?.get(1)?.replace(Regex("_+"), " ") ?: name }
        .replaceFirstChar(Char::uppercaseChar).takeIf(String::isNotBlank)
}

private val READS = setOf("read", "read_file", "view_file", "view", "cat")
private val EDITS = setOf("edit", "multiedit", "write", "write_file", "write_to_file", "create_file", "notebookedit", "apply_patch", "replace_file_content")

/** A summary without the tool's name before it (`brief` in lib/timeline.ts). */
private fun brief(name: String, summary: String): String {
    val prefix = Regex("([^\\s:]+): ").matchAt(summary, 0)
    if (prefix != null && bare(name).endsWith(bare(prefix.groupValues[1]))) return summary.substring(prefix.value.length)
    return if (bare(name).endsWith(bare(summary))) "" else summary
}

private fun bare(text: String) = text.lowercase().filter { it in 'a'..'z' || it in '0'..'9' }

/** One agent at work, for the notification. [start]: when its turn began, in seconds by the clock of its host; 0 if nobody knows. */
data class Row(val id: String, val title: String, val work: Work, val start: Long, val works: Boolean)

/**
 * Whose turns go on, and which of them were put away. A question is a part of the turn, so what was put away before it
 * stays away after it. [known]: those put away when the app was ended.
 */
class Turns(known: Map<String, String> = emptyMap()) {
    private data class Turn(val start: Long, val since: Long, val works: Boolean, val away: Boolean = false)

    private val turns = LinkedHashMap<String, Turn>()

    /** Those at work that were not put away, the latest begun first. */
    var rows = emptyList<Row>()
        private set

    init {
        for ((id, text) in known) {
            val (start, since, works) = text.split(' ').takeIf { it.size == 3 } ?: continue
            turns[id] = Turn(start.toLongOrNull() ?: continue, since.toLongOrNull() ?: continue, works == "true", away = true)
        }
    }

    /** [gone]: hosts of which it is not known what became of their agents. */
    fun hear(talks: List<Talk>, gone: Set<String> = emptySet()) {
        val now = LinkedHashMap(turns.filterKeys { hostOf(it) in gone })
        val shown = mutableListOf<Row>()
        for (talk in talks.filter { hostOf(it.id) !in gone }) {
            val works = talk.state == "working"
            if (talk.work == null && talk.state != "waiting") continue
            val old = turns[talk.id]
            // One turn right after another: only the time tells of it
            val same = old != null && !(old.works && works && old.since != talk.since)
            val turn = Turn(
                start = if (same && old.start != 0L) old.start else if (works || talk.state == "waiting") talk.since else 0,
                since = talk.since,
                works = works,
                away = same && old.away,
            )
            now[talk.id] = turn
            if (talk.work != null && !turn.away) shown += Row(talk.id, talk.title, talk.work, turn.start, works)
        }
        turns.clear()
        turns.putAll(now)
        rows = shown.sortedByDescending(Row::start)
    }

    fun putAway(ids: Collection<String>) {
        for (id in ids) turns[id]?.let { turns[id] = it.copy(away = true) }
        rows = rows.filter { it.id !in ids }
    }

    /** To be kept for when Android ends the app. */
    fun known(): Map<String, String> = turns.filterValues(Turn::away).mapValues { (_, turn) -> "${turn.start} ${turn.since} ${turn.works}" }

    private fun hostOf(id: String) = id.substringBefore('/', "")
}
