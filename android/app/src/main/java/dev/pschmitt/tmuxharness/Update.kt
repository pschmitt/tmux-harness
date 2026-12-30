package dev.pschmitt.tmuxharness

import java.net.URL
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/** What is newer than the installed app: its commit, its version code, and what changed in the app since. */
data class Update(val commit: String, val code: Int, val changes: List<String>) {
    fun json(): String = JSONObject(mapOf("commit" to commit, "code" to code, "changes" to JSONArray(changes))).toString()

    /** Where updates come from: fixed in the build, never told by a server or a user. */
    class Source(api: String, files: String) {
        private val api = api.trimEnd('/')
        private val files = files.trimEnd('/')

        val newest get() = "$api/git/ref/tags/latest"
        val sums get() = "$files/SHA256SUMS"
        val apk get() = "$files/$APK"

        /** How far apart the two are. The second page has none of the changed files, which can be megabytes. */
        fun between(installed: String, newest: String) = "$api/compare/$installed...$newest?per_page=1&page=2"

        fun changes(newest: String, since: String) = "$api/commits?sha=$newest&path=android&since=${since.replace("+", "%2B")}&per_page=$MOST"

        /** Also for each address that an answer sends on to. */
        fun trusts(url: URL): Boolean {
            if (url.protocol != "https" || url.userInfo != null) return false
            if (listOf(api, files).any { origin(URL(it)) == origin(url) }) return true
            // Where GitHub keeps the files of its releases
            return url.host.endsWith(".githubusercontent.com") && port(url) == 443 && URL(files).host == "github.com"
        }

        private fun origin(url: URL) = url.host.lowercase() to port(url)
        private fun port(url: URL) = if (url.port == -1) url.defaultPort else url.port
    }

    /** What an APK says of itself. */
    data class Facts(val name: String?, val certificates: Set<String>, val code: Long)

    enum class Refusal(val text: Int) {
        DAMAGED(R.string.update_damaged),
        FOREIGN(R.string.update_foreign),
        SIGNATURE(R.string.update_signature),
        OLDER(R.string.update_older),
    }

    companion object {
        const val APK = "tmux-harness-android-latest-app-release.apk"
        const val MOST = 30
        private val COMMIT = Regex("[0-9a-f]{40}")

        fun parse(text: String?): Update? = reading(text) { json ->
            val changes = json.getJSONArray("changes")
            Update(json.getString("commit"), json.getInt("code"), (0 until changes.length()).map(changes::getString))
        }

        /** The commit of the newest build. */
        fun newest(answer: String): String? = reading(answer) { json ->
            json.getJSONObject("object").takeIf { it.getString("type") == "commit" }?.getString("sha")?.takeIf(COMMIT::matches)
        }

        /** By how many commits it is newer than the installed one: the version code is their number. 0: it is not. */
        fun ahead(answer: String): Int? = reading(answer) { json -> if (json.getInt("behind_by") > 0) 0 else json.getInt("ahead_by") }

        /** First lines only, and not the commit that is installed. */
        fun changes(answer: String, installed: String): List<String> = try {
            val all = JSONArray(answer)
            (0 until all.length()).map(all::getJSONObject)
                .filter { it.getString("sha") != installed }
                .map { it.getJSONObject("commit").getString("message").lineSequence().first().filterNot(Char::isISOControl).trim().take(200) }
                .filter(String::isNotEmpty)
        } catch (_: JSONException) {
            emptyList()
        }

        /** What `SHA256SUMS` has for our file. */
        fun sum(sums: String): String? = sums.lineSequence()
            .mapNotNull { Regex("([0-9a-fA-F]{64}) [ *](.+)").matchEntire(it.trimEnd()) }
            .singleOrNull { it.groupValues[2] == APK }?.groupValues?.get(1)?.lowercase()

        /** Why [file] must not take the place of [installed]; null: it may. */
        fun refusal(installed: Facts, file: Facts?): Refusal? = when {
            file == null -> Refusal.DAMAGED
            file.name != installed.name -> Refusal.FOREIGN
            installed.certificates.isEmpty() || file.certificates != installed.certificates -> Refusal.SIGNATURE
            file.code <= installed.code -> Refusal.OLDER
            else -> null
        }

        private fun <T> reading(text: String?, read: (JSONObject) -> T?): T? = try {
            text?.let { read(JSONObject(it)) }
        } catch (_: JSONException) {
            null
        }
    }
}
