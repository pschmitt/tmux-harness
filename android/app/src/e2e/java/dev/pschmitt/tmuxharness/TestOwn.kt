package dev.pschmitt.tmuxharness

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.ParcelFileDescriptor
import dev.pschmitt.tmuxharness.shell.Languages
import dev.pschmitt.tmuxharness.shell.OwnRecognizer
import kotlin.concurrent.thread

internal val ownRecognizer: OwnRecognizer = TestOwn

/** Stands in for Gemini Nano. It has no language until the test says so (`drive.py`, `own`), as on most phones. */
internal object TestOwn : OwnRecognizer {
    override val name = "Gemini Nano"
    private var there = emptyList<String>()
    private var coming = emptyList<String>()
    private var can = emptyList<String>()
    private var fetched = {}
    private var heard: OwnRecognizer.Heard? = null
    private var starts = 0

    @Volatile
    private var given = 0

    override fun languages(wanted: List<String>, then: (Languages) -> Unit) = then(Languages(there, coming, can))

    override fun fetch(language: String, then: () -> Unit) {
        can = can - language
        coming = coming + language
        fetched = then
        then()
    }

    override fun listen(language: String, sound: ParcelFileDescriptor, heard: OwnRecognizer.Heard): AutoCloseable {
        starts++
        given = 0
        this.heard = heard
        thread {
            ParcelFileDescriptor.AutoCloseInputStream(sound).use { from ->
                val part = ByteArray(1600)
                while (true) {
                    val got = from.read(part)
                    if (got < 0) break
                    given += got
                }
            }
        }
        return AutoCloseable { if (this.heard === heard) this.heard = null }
    }

    private fun carryOut(what: String, said: String): String {
        val all = said.split(',').filter(String::isNotEmpty)
        when (what) {
            "there" -> there = all.also { coming = coming - it.toSet() }
            "can" -> can = all
            "fetched" -> fetched()
            "asked" -> return "starts=$starts given=$given there=$there coming=$coming can=$can"
            else -> {
                val to = heard ?: return "nobody listens"
                when (what) {
                    "partial" -> to.running(said)
                    "kept" -> to.kept(said, null)
                    "fail" -> to.over(failed = true)
                    else -> return "what?"
                }
            }
        }
        return "done"
    }

    class Told : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            resultData = carryOut(intent.getStringExtra("what").orEmpty(), intent.getStringExtra("said").orEmpty())
        }
    }
}
