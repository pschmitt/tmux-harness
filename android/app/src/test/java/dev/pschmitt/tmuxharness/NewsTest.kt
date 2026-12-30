package dev.pschmitt.tmuxharness

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class NewsTest {
    private val news = News()

    private fun take(text: String) = news.take(JSONObject(text))

    private fun first() = take(
        """{"type":"news","at":"a.1","hosts":[
          {"host":"","full":true,"label":"desk","link":"live","sessions":[{"paneId":"%1","set":{"id":"claude:1","title":"Fix the clock","state":"working","lastSnippet":"Looking"}}]},
          {"host":"lap","full":true,"label":"laptop","sessions":[{"paneId":"%1","set":{"id":"codex:2","windowName":"docs","state":"idle","lastSnippet":"You: look at it"}}]}]}""",
    )

    @Test fun followsTheChanges() {
        first()
        assertEquals("a.1", news.at)
        assertEquals(
            listOf(Talk("claude:1", "Fix the clock on desk", "working", "Looking"), Talk("lap/codex:2", "docs on laptop", "idle", "")),
            news.talks().map { it.copy(work = null) },
        )
        assertEquals(listOf(true, false), news.talks().map { it.work != null })
        take("""{"at":"a.2","hosts":[{"host":"","sessions":[{"paneId":"%1","set":{"state":"done","lastSnippet":null},"unset":["title"]}],"gone":[]}]}""")
        assertEquals(Talk("claude:1", "An agent on desk", "done", ""), news.talks()[0])
        take("""{"at":"a.3","hosts":[{"host":"","sessions":[{"paneId":"%1","new":true,"set":{"id":"claude:3","state":"idle"}}]},{"host":"lap","gone":["%1"]}]}""")
        assertEquals(listOf("claude:3"), news.talks().map(Talk::id))
        take("""{"at":"b.1","hosts":[{"host":"","full":true,"label":"desk","sessions":[]}]}""")
        assertEquals(emptyList<Talk>(), news.talks())
        take("""{"at":"b.2","something":"new"}""")
        assertEquals("b.2", news.at)
    }

    private fun dialog(detail: String = """["rm -rf build"]""", yes: String = "Yes", no: String = "No, and tell Claude", more: String = "") = question(
        JSONObject("""{"id":"d1","title":"Bash command","question":"Proceed?","detail":$detail,"options":[{"key":"1","label":"$yes"},{"key":"2","label":"Yes, always"},{"key":"3","label":"$no"}]$more}"""),
    )

    @Test fun offersTwoButtonsOnlyForWhatIsShownInFull() {
        assertEquals(Question("d1", "Bash command\nrm -rf build", "option:1", "option:3"), dialog())
        val closed = Question("d1", "Proceed?", null, null)
        assertEquals(closed, dialog(detail = "[]"))
        assertEquals(closed, dialog(detail = """["rm -rf …"]"""))
        assertEquals(closed, dialog(detail = """["${"x".repeat(241)}"]"""))
        assertEquals(closed, dialog(detail = """["1","2","3","4","5","6"]"""))
        assertEquals(closed, dialog(yes = "Yesterday"))
        assertEquals(closed, dialog(no = "Nothing"))
        assertEquals(closed, dialog(more = ""","warning":"Careful""""))
        assertEquals(closed, dialog(more = ""","questions":[{"question":"Which?"}]"""))
        assertNull(question(JSONObject("""{"question":"Which?","detail":["a"],"options":[{"key":"1","label":"Yes"},{"key":"2","label":"No"}]}""")).allow)
    }

    private fun talk(state: String, dialog: String? = null, id: String = "1") = Talk(id, "t", state, "", dialog?.let { Question(it, "?", null, null) })

    private fun Bell.says(vararg talks: Talk) = hear(talks.toList()).let { it.ring.map(Talk::id) to it.over }

    @Test fun ringsForWhatBegan() {
        val bell = Bell(null)
        assertEquals("nothing of what was there before", emptyList<String>() to emptyList<String>(), bell.says(talk("waiting", "a")))
        assertEquals("the next question", listOf("1") to emptyList<String>(), bell.says(talk("waiting", "b")))
        assertEquals("not twice", emptyList<String>() to emptyList<String>(), bell.says(talk("waiting", "b")))
        assertEquals("answered elsewhere", emptyList<String>() to listOf("1"), bell.says(talk("working")))
        assertEquals("done", listOf("1") to emptyList<String>(), bell.says(talk("done")))
        assertEquals("read", emptyList<String>() to listOf("1"), bell.says(talk("idle")))
        assertEquals("done, but nobody saw it work", emptyList<String>() to listOf("1"), bell.says(talk("done")))
        assertEquals("a new one that asks", listOf("2") to emptyList<String>(), bell.says(talk("done"), talk("error", id = "2")))
        assertEquals("closed", emptyList<String>() to listOf("2"), bell.says(talk("done")))
    }

    @Test fun waitsForAHostThatIsAway() {
        val bell = Bell(mapOf("lap/1" to "waiting a", "2" to "idle 0"))
        val none = bell.hear(listOf(talk("idle", id = "2")), setOf("lap"))
        assertEquals(emptyList<String>(), none.over)
        assertEquals(emptyList<String>() to emptyList<String>(), bell.says(talk("idle", id = "2"), talk("waiting", "a", "lap/1")))
        take("""{"at":"a","hosts":[{"host":"","full":true,"link":"live"},{"host":"lap","full":true,"link":"connecting"}]}""")
        assertEquals(setOf("lap"), news.away())
    }

    @Test fun saysTheAnswerThatCameLater() {
        val bell = Bell(mapOf("1" to "working 1", "2" to "done 1"))
        val now = listOf(talk("done"), talk("done", id = "2").copy(since = 1))
        assertEquals(emptyList<Talk>(), bell.hear(now).more)
        assertEquals(listOf("1"), bell.hear(now.map { it.copy(said = "All well") }).more.map(Talk::id))
        assertEquals(emptyList<Talk>(), bell.hear(now.map { it.copy(said = "All well") }).more)
    }

    @Test fun goesOnWhereItWas() {
        val bell = Bell(mapOf("1" to "working 5", "2" to "waiting a"))
        assertEquals(listOf("1") to emptyList<String>(), bell.says(talk("done"), talk("waiting", "a", "2")))
        assertEquals(mapOf("1" to "done 0", "2" to "waiting a"), bell.known())
    }

    @Test fun hearsOfATurnThatWasTooShortToSee() {
        val bell = Bell(mapOf("1" to "idle 5", "2" to "done 5", "3" to "waiting a", "4" to "done 5"))
        val now = listOf("1" to 9L, "2" to 9L, "3" to 9L, "4" to 5L).map { (id, since) -> talk("done", id = id).copy(since = since) }
        assertEquals(listOf("1", "2", "3") to emptyList<String>(), bell.says(*now.toTypedArray()))
    }
}
