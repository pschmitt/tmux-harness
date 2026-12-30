package dev.pschmitt.tmuxharness

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class MessageTest {
    @Test fun takesWhatThePageSays() {
        assertEquals(Message.Ready, Message.parse("""{"type":"ready"}"""))
        assertEquals(Message.Quotable(true), Message.parse("""{"type":"quotable","on":true}"""))
        assertEquals(Message.Edge(false), Message.parse("""{"type":"edge","on":false}"""))
        assertEquals(Message.Look(0xff1b2029.toInt(), dark = true), Message.parse("""{"type":"look","color":"#1b2029"}"""))
        assertEquals(Message.Look(0xffe6ebf3.toInt(), dark = false), Message.parse("""{"type":"look","color":"#e6ebf3"}"""))
        assertEquals(Message.Back(true), Message.parse("""{"type":"back","taken":true}"""))
        assertEquals(Message.Listen("de-DE"), Message.parse("""{"type":"listen","language":"de-DE"}"""))
        assertEquals(Message.Listen(""), Message.parse("""{"type":"listen","language":"x; y"}"""))
        assertEquals(Message.Hush(false), Message.parse("""{"type":"hush","drop":false}"""))
    }

    @Test fun dropsAnythingElse() {
        for (text in listOf(
            null, "", "x", "[]", "{}", """{"type":"open","url":"https://evil.example"}""", """{"type":"edge"}""", """{"type":"edge","on":"maybe"}""",
            """{"type":"look","color":"red"}""", """{"type":"look","color":"#1b2029ff"}""", """{"type":"ready","x":"${"y".repeat(2000)}"}""",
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
