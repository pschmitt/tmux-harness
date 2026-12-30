package dev.pschmitt.tmuxharness

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkTest {
    private fun work(text: String) = workOf(JSONObject(text))

    @Test fun saysWhatIsDone() {
        assertNull(work("""{"agent":"claude","state":"done","step":{"name":"Bash","summary":"Bash: List files"}}"""))
        assertEquals(Work("codex", "Codex", null, null, null), work("""{"agent":"codex","state":"working"}"""))
        assertEquals(
            Work("claude", "Claude Work", "#af87ff", "List files", null),
            work("""{"agent":"claude","label":"Claude Work","color":"#af87ff","state":"working","step":{"name":"Bash","summary":"Bash: list files"}}"""),
        )
    }

    @Test fun wordsAStepAsThePageDoes() {
        assertEquals("Check the retries", stepOf("Bash", "Bash: check the retries"))
        assertEquals("Read app.ts", stepOf("Read", "Read: /home/me/src/app.ts"))
        assertEquals("Wrote app.ts", stepOf("Edit", "Edit: /home/me/src/app.ts"))
        assertEquals("Start work", stepOf("mcp__plugin_hm_concord__start_work", "hm/concord/start_work"))
        assertEquals("Needle", stepOf("Grep", "Grep: needle"))
        assertEquals("ExitPlanMode", stepOf("ExitPlanMode", ""))
        assertNull(stepOf("", ""))
    }

    private fun panel(ended: Int, of: Int, current: String, running: Boolean = true) = """{"kind":"progress","running":$running,"progress":{"current":$current,"steps":[${
        (0 until of).joinToString { """{"label":"Step $it","startedAt":1,"endedAt":${if (it < ended) "2" else "null"}}""" }}]}}"""

    @Test fun knowsHowFarOnlyWhereSomebodySaysIt() {
        val at = """"agent":"claude","state":"working","since":100"""
        assertEquals(Progress(2, 5, Progress.What.STEPS), work("""{$at,"panels":[{"kind":"log","running":true},${panel(2, 5, "2")}]}""")?.progress)
        assertEquals("Step 2", work("""{$at,"panels":[${panel(2, 5, "2")}]}""")?.step)
        assertNull("one that is over", work("""{$at,"panels":[${panel(2, 5, "2", running = false)}]}""")?.progress)
        val agent = { status: String, started: Long -> """{"kind":"agent","status":"$status","startedAt":$started}""" }
        assertEquals(
            "those of this turn, and what still runs",
            Progress(1, 3, Progress.What.AGENTS),
            work("""{$at,"tasks":[${agent("completed", 99_000)},${agent("running", 99_000)},${agent("completed", 100_000)},${agent("running", 101_000)},{"kind":"shell","status":"running","startedAt":101000}]}""")?.progress,
        )
        assertNull("one says nothing", work("""{$at,"tasks":[${agent("running", 101_000)}]}""")?.progress)
        assertNull("all are done", work("""{$at,"tasks":[${agent("completed", 101_000)},${agent("completed", 101_000)}]}""")?.progress)
    }

    @Test fun followsAMove() {
        val move = { phase: String, more: String -> work("""{"agent":"claude","state":"idle","moving":{"to":"laptop","phase":"$phase"$more}}""") }
        assertEquals(Work("claude", "Claude", null, "Moving to laptop", Progress(42, 100, Progress.What.PERCENT), moves = true), move("copying", ""","bytes":421,"total":1000"""))
        assertNull(move("copying", ""","bytes":421""")?.progress)
        assertNull("the rest is not known", move("starting", ""","bytes":1000,"total":1000""")?.progress)
        assertNull("until the agent is done, and while it asks, nothing moves", move("waiting", "") ?: move("asking", ""))
    }

    private fun talk(id: String, state: String, since: Long, step: String? = null) =
        Talk(id, "Talk $id", state, "", since = since, work = if (state == "working") Work("claude", "Claude", null, step, null) else null)

    private fun Turns.says(vararg talks: Talk, gone: Set<String> = emptySet()): List<Pair<String, Long>> {
        hear(talks.toList(), gone)
        return rows.map { it.id to it.start }
    }

    @Test fun countsFromTheBeginningOfTheTurn() {
        val turns = Turns()
        assertEquals(listOf("2" to 20L, "1" to 10L), turns.says(talk("1", "working", 10), talk("2", "working", 20), talk("3", "done", 30)))
        assertEquals("a question is a part of it", emptyList<Any>(), turns.says(talk("1", "waiting", 15)))
        assertEquals(listOf("1" to 10L), turns.says(talk("1", "working", 17)))
        assertEquals("the next one", listOf("1" to 40L), turns.says(talk("1", "working", 40)))
        assertEquals(emptyList<Any>(), turns.says(talk("1", "done", 50)))
        assertEquals(listOf("1" to 60L), turns.says(talk("1", "working", 60)))
    }

    @Test fun staysAwayUntilTheNextTurn() {
        val turns = Turns()
        turns.says(talk("1", "working", 10), talk("lap/2", "working", 20))
        turns.putAway(listOf("1"))
        assertEquals(listOf("lap/2"), turns.rows.map(Row::id))
        turns.putAway(listOf("lap/2"))
        assertEquals("nor after a question", emptyList<Any>(), turns.says(talk("1", "waiting", 15), talk("lap/2", "working", 20)))
        assertEquals(emptyList<Any>(), turns.says(talk("1", "working", 17), talk("lap/2", "working", 20)))

        val again = Turns(turns.known())
        assertEquals("nor when the app was ended, nor while its host is away", emptyList<Any>(), again.says(talk("1", "working", 17), gone = setOf("lap")))
        assertEquals(emptyList<Any>(), again.says(talk("1", "working", 17), talk("lap/2", "working", 20)))
        assertEquals("another one is told of", listOf("3" to 30L), again.says(talk("1", "working", 17), talk("3", "working", 30)))
        again.says(talk("1", "done", 40))
        assertEquals(emptyMap<String, String>(), again.known())
        assertEquals(listOf("1" to 41L), again.says(talk("1", "working", 41)))
        assertEquals("nothing of what is kept can break it", emptyList<Row>(), Turns(mapOf("1" to "x", "2" to "1 y true")).rows)
    }

    @Test fun tellsNewsFromProgress() {
        val row = Row("1", "Fix it", Work("claude", "Claude", null, "Read a.ts", null), 10, works = true)
        val card = Live.Card(listOf(row), lost = false, chip = true, locked = false, stops = true)
        assertTrue(card.copy(rows = listOf(row.copy(work = row.work.copy(step = "Wrote a.ts")))).continues(card))
        assertFalse(card.continues(null))
        assertFalse(card.copy(lost = true).continues(card))
        assertFalse(card.copy(rows = listOf(row.copy(start = 20))).continues(card))
        assertFalse(card.copy(rows = listOf(row, row.copy(id = "2"))).continues(card))
    }
}
