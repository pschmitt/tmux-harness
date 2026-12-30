package dev.pschmitt.tmuxharness

import android.content.Intent
import android.os.Bundle
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding
import java.io.IOException
import java.util.concurrent.Executors

/** Asks which server the app is for: at the first start, and when that changes. */
class ServerActivity : ComponentActivity() {
    private val worker = Executors.newSingleThreadExecutor()
    private val settings by lazy { Settings(this) }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        setContentView(R.layout.server)
        ViewCompat.setOnApplyWindowInsetsListener(findViewById(R.id.root)) { root, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime(),
            )
            root.updatePadding(bars.left, bars.top, bars.right, bars.bottom)
            WindowInsetsCompat.CONSUMED
        }
        val address = findViewById<EditText>(R.id.address)
        val before = settings.server
        if (savedInstanceState == null) address.setText(before?.origin?.removePrefix("https://"))
        findViewById<View>(R.id.leaving).visibility = if (before == null) View.GONE else View.VISIBLE
        address.setOnEditorActionListener { _, action, _ ->
            if (action != EditorInfo.IME_ACTION_GO) return@setOnEditorActionListener false
            connect(address.text.toString())
            true
        }
        findViewById<Button>(R.id.connect).setOnClickListener { connect(address.text.toString()) }
        address.requestFocus()
    }

    override fun onDestroy() {
        worker.shutdownNow()
        super.onDestroy()
    }

    private fun connect(typed: String) {
        val server = Server.parse(typed) ?: return say(getString(if (typed.trim().startsWith("http://")) R.string.https_only else R.string.no_address))
        val button = findViewById<Button>(R.id.connect)
        button.isEnabled = false
        say(getString(R.string.asking))
        worker.execute {
            val problem = try {
                if (server.answers()) null else R.string.something_else
            } catch (e: IOException) {
                reason(e)
            }
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                button.isEnabled = true
                if (problem != null) return@runOnUiThread say(getString(problem))
                settings.server = server
                startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK))
                finish()
            }
        }
    }

    private fun say(text: String) {
        findViewById<TextView>(R.id.status).text = text
    }
}
