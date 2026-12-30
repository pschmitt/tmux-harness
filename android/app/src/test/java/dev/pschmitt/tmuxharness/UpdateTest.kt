package dev.pschmitt.tmuxharness

import java.net.URL
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class UpdateTest {
    private val source = Update.Source("https://api.github.com/repos/pschmitt/tmux-harness", "https://github.com/pschmitt/tmux-harness/releases/download/latest")
    private val old = "a".repeat(40)
    private val new = "b".repeat(40)

    @Test fun trustsOnlyWhereTheReleasesAre() {
        for (url in listOf(source.newest, source.sums, source.apk, "https://release-assets.githubusercontent.com/x?sig=1", "https://github.com:443/x")) assertTrue(url, source.trusts(URL(url)))
        for (url in listOf(
            "http://github.com/pschmitt/tmux-harness", "https://github.com.example.org/x", "https://example.org/github.com",
            "https://githubusercontent.com.example.org/x", "https://evilgithubusercontent.com/x", "https://github.com:8443/x",
            "https://x.githubusercontent.com:8443/x", "https://github.com@example.org/x", "https://me:pw@github.com/x", "ftp://github.com/x",
        )) assertFalse(url, source.trusts(URL(url)))
    }

    @Test fun theTestsSourceDoesNotTrustGitHub() {
        val test = Update.Source("https://localhost:8445/api", "https://localhost:8445/files")
        assertTrue(test.trusts(URL(test.apk)))
        assertFalse(test.trusts(URL("https://localhost:8446/files")))
        assertFalse(test.trusts(URL("https://x.githubusercontent.com/x")))
    }

    @Test fun addressesHoldWhatTheyAreTold() {
        assertEquals("https://api.github.com/repos/pschmitt/tmux-harness/compare/$old...$new?per_page=1&page=2", source.between(old, new))
        assertTrue(source.changes(new, "2026-12-30T10:00:00+01:00").contains("since=2026-12-30T10:00:00%2B01:00&"))
    }

    @Test fun readsTheNewestCommit() {
        assertEquals(new, Update.newest("""{"object":{"sha":"$new","type":"commit"}}"""))
        assertNull(Update.newest("""{"object":{"sha":"$new","type":"tag"}}"""))
        assertNull(Update.newest("""{"object":{"sha":"../../x","type":"commit"}}"""))
        for (strange in listOf("", "[]", "{}", "<html>")) assertNull(Update.newest(strange))
    }

    @Test fun onlyAheadIsNewer() {
        assertEquals(12, Update.ahead("""{"status":"ahead","ahead_by":12,"behind_by":0}"""))
        assertEquals(0, Update.ahead("""{"status":"identical","ahead_by":0,"behind_by":0}"""))
        assertEquals(0, Update.ahead("""{"status":"behind","ahead_by":0,"behind_by":3}"""))
        assertEquals(0, Update.ahead("""{"status":"diverged","ahead_by":2,"behind_by":1}"""))
        assertNull(Update.ahead("""{"message":"Not Found"}"""))
    }

    @Test fun saysWhatChanged() {
        val answer = """[{"sha":"$new","commit":{"message":"Android app: it updates itself\n\nMore about it"}},
            {"sha":"${"c".repeat(40)}","commit":{"message":"  A bell\u0007 "}},
            {"sha":"$old","commit":{"message":"What is installed"}}]"""
        assertEquals(listOf("Android app: it updates itself", "A bell"), Update.changes(answer, old))
        assertEquals(emptyList<String>(), Update.changes("{}", old))
    }

    @Test fun keepsWhatItFound() {
        val update = Update(new, 812, listOf("One", "\"Two\""))
        assertEquals(update, Update.parse(update.json()))
        for (strange in listOf(null, "", "{}", "x")) assertNull(Update.parse(strange))
    }

    @Test fun findsTheChecksumOfOurFileOnly() {
        val sums = "${"0".repeat(64)}  tmux-harness-android-latest-app-debug.apk\n${"AB".repeat(32)}  ${Update.APK}\r\n${"1".repeat(64)}  fdroid-metadata.zip\n"
        assertEquals("ab".repeat(32), Update.sum(sums))
        assertNull(Update.sum("${"0".repeat(64)}  other-${Update.APK}"))
        assertNull(Update.sum("${"0".repeat(63)}  ${Update.APK}"))
        // Two that contradict each other
        assertNull(Update.sum("${"0".repeat(64)}  ${Update.APK}\n${"1".repeat(64)}  ${Update.APK}"))
        assertNull(Update.sum(""))
    }

    @Test fun refusesWhatIsNotTheNextVersionOfThisApp() {
        val installed = Update.Facts("app", setOf("key"), 10)
        assertNull(Update.refusal(installed, Update.Facts("app", setOf("key"), 11)))
        assertEquals(Update.Refusal.DAMAGED, Update.refusal(installed, null))
        assertEquals(Update.Refusal.FOREIGN, Update.refusal(installed, Update.Facts("app.debug", setOf("key"), 11)))
        assertEquals(Update.Refusal.SIGNATURE, Update.refusal(installed, Update.Facts("app", setOf("other"), 11)))
        assertEquals(Update.Refusal.SIGNATURE, Update.refusal(installed, Update.Facts("app", setOf("key", "other"), 11)))
        assertEquals(Update.Refusal.SIGNATURE, Update.refusal(installed, Update.Facts("app", emptySet(), 11)))
        assertEquals(Update.Refusal.SIGNATURE, Update.refusal(Update.Facts("app", emptySet(), 10), Update.Facts("app", emptySet(), 11)))
        assertEquals(Update.Refusal.OLDER, Update.refusal(installed, Update.Facts("app", setOf("key"), 10)))
        assertEquals(Update.Refusal.OLDER, Update.refusal(installed, Update.Facts("app", setOf("key"), 9)))
    }
}
