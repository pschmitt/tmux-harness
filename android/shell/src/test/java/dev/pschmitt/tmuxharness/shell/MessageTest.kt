package dev.pschmitt.tmuxharness.shell

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class MessageTest {
    @Test fun takesWhatThePageSays() {
        assertEquals(Message.Ready(false), Message.parse("""{"type":"ready"}"""))
        assertEquals(Message.Ready(true), Message.parse("""{"type":"ready","draws":true}"""))
        assertEquals(Message.Drawn, Message.parse("""{"type":"drawn"}"""))
        assertEquals(Message.Quotable(true), Message.parse("""{"type":"quotable","on":true}"""))
        assertEquals(Message.Edge(false), Message.parse("""{"type":"edge","on":false}"""))
        assertEquals(Message.Look(0xff1b2029.toInt(), dark = true, act = null), Message.parse("""{"type":"look","color":"#1b2029"}"""))
        assertEquals(Message.Look(0xffe6ebf3.toInt(), dark = false, act = 0xff1f62a8.toInt()), Message.parse("""{"type":"look","color":"#e6ebf3","act":"#1f62a8"}"""))
        assertEquals(Message.Back(true), Message.parse("""{"type":"back","taken":true}"""))
        fun listen(vararg languages: String) = Message.Listen(Recognizer.Ask(languages.toList(), local = false, own = false, names = emptyList(), namesAnywhere = false), quiet = false, headset = false)
        assertEquals(listen("de-DE"), Message.parse("""{"type":"listen","language":"de-DE"}"""))
        assertEquals(listen(), Message.parse("""{"type":"listen","language":"x; y"}"""))
        assertEquals(
            Message.Listen(Recognizer.Ask(listOf("de-DE", "en-US"), local = true, own = true, names = listOf("login.rs"), namesAnywhere = true), quiet = true, headset = true),
            Message.parse("""{"type":"listen","language":"de-DE","languages":["de-DE","en-US","x; y"],"local":true,"own":true,"names":["login.rs","x","a\nb"],"anywhere":true,"quiet":true,"headset":true}"""),
        )
        assertEquals(Message.Languages(listOf("de-DE")), Message.parse("""{"type":"languages","wanted":["de-DE","x; y"]}"""))
        assertEquals(Message.Fetch("de-DE", own = true), Message.parse("""{"type":"fetch","language":"de-DE","own":true}"""))
        assertNull(Message.parse("""{"type":"fetch","language":"x; y"}"""))
        assertEquals(Message.Hush(false), Message.parse("""{"type":"hush","drop":false}"""))
    }

    @Test fun takesWhereImagesGo() {
        assertEquals(Message.Takes("lap/claude:1"), Message.parse("""{"type":"takes","to":"lap/claude:1"}"""))
        assertEquals(Message.Takes(null), Message.parse("""{"type":"takes","to":""}"""))
        assertEquals(Message.Takes(null), Message.parse("""{"type":"takes","to":"a\nb"}"""))
        assertNull(Message.parse("""{"type":"takes"}"""))
    }

    @Test fun namesWhatIsPasted() {
        assertEquals("image/webp", Shared.imageType("image/webp.wasticker"))
        assertEquals("image/gif", Shared.imageType("image/gif"))
        assertEquals("pasted.jpeg", Shared.pasted("image/jpeg"))
        assertEquals("pasted.svg", Shared.pasted("image/svg+xml"))
        val pasted = JSONObject(Told.pasted("claude:1", listOf(Shared.File("pasted.gif", "image/gif", ByteArray(3)))))
        assertEquals("claude:1", pasted.getString("to"))
        assertEquals("image/gif", pasted.getJSONArray("files").getJSONObject(0).getString("type"))
    }

    @Test fun takesWhatIsForThePhone() {
        assertEquals(Message.Bell(true), Message.parse("""{"type":"bell","on":true}"""))
        assertEquals(Message.Awake(false), Message.parse("""{"type":"awake","on":false}"""))
        assertEquals(Message.Busy(true), Message.parse("""{"type":"busy","on":true}"""))
        assertEquals(Message.Options, Message.parse("""{"type":"options"}"""))
        assertEquals(
            Message.Talks(listOf(Message.Named("lap/claude:1", "Fix it"))),
            Message.parse("""{"type":"talks","all":[{"id":"lap/claude:1","title":" Fix\n it"},{"id":"","title":"x"},{"id":"a\nb","title":"x"},{"id":"c","title":" "},{"id":"5th","title":"x"}]}"""),
        )
    }

    @Test fun takesWhatIsForAnAppWithTerminals() {
        assertEquals(Message.Waiting(2), Message.parse("""{"type":"waiting","prompts":2}"""))
        assertEquals(Message.Terminal("lap", "@12"), Message.parse("""{"type":"terminal","host":"lap","window":"@12"}"""))
        assertEquals(Message.Terminal("", "@1"), Message.parse("""{"type":"terminal","host":"","window":"@1"}"""))
        for (window in listOf("1", "%1", "@", "@1;ls", "@1\\n")) {
            assertNull(window, Message.parse("""{"type":"terminal","host":"lap","window":"$window"}"""))
        }
        assertNull(Message.parse("""{"type":"terminal","host":"a\nb","window":"@1"}"""))
    }

    @Test fun takesFontsAndSwipes() {
        assertEquals(Message.Font(Message.Use.Panels), Message.parse("""{"type":"font","of":"panels"}"""))
        assertNull(Message.parse("""{"type":"font","of":"/etc/hosts"}"""))
        assertEquals(Message.Swiped(true), Message.parse("""{"type":"swipe","right":true}"""))
        assertFalse(JSONObject(Told.font(Message.Use.Chat, null)).has("name"))
    }

    @Test fun dropsAnythingElse() {
        for (text in listOf(
            null, "", "x", "[]", "{}", """{"type":"open","url":"https://evil.example"}""", """{"type":"edge"}""", """{"type":"edge","on":"maybe"}""",
            """{"type":"look","color":"red"}""", """{"type":"look","color":"#1b2029ff"}""", """{"type":"ready","x":"${"y".repeat(5000)}"}""",
        )) {
            assertNull("$text", Message.parse(text))
        }
    }

    @Test fun tellsThePage() {
        assertEquals("quote", JSONObject(Told.quote()).getString("type"))
        assertEquals("no-speech", JSONObject(Told.heardAll("no-speech")).getString("error"))
        assertFalse(JSONObject(Told.heardAll(null)).has("error"))
        val shared = JSONObject(Told.shared("a \"b\"\n</script>", listOf(Shared.File("x.png", "image/png", ByteArray(3)))))
        assertEquals("a \"b\"\n</script>", shared.getString("text"))
        assertEquals("x.png", shared.getJSONArray("files").getJSONObject(0).getString("name"))
    }
}
