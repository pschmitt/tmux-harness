package dev.pschmitt.tmuxharness

import android.Manifest
import android.annotation.SuppressLint
import android.app.KeyguardManager
import android.content.pm.PackageManager
import android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_STRONG
import android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.SystemClock
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.Button
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import dev.pschmitt.tmuxharness.shell.R as ShellR
import dev.pschmitt.tmuxharness.shell.reason
import java.io.IOException
import java.security.GeneralSecurityException
import java.util.concurrent.Executors

/** What all screens of the app have: the app's lock before them, if it is on, and the way to switch notifications on. */
abstract class LockedActivity : ComponentActivity() {
    protected val settings by lazy { Settings(this) }
    protected val worker = Executors.newSingleThreadExecutor()
    private var cover: View? = null
    private var asking = false

    override fun onStart() {
        super.onStart()
        count++
        if (count == 1) Updates.seen(this)
        secret(settings.lock)
        if (settings.lock && !open()) cover() else uncover()
    }

    override fun onStop() {
        super.onStop()
        count--
        if (count == 0 && cover == null) leftAt = SystemClock.elapsedRealtime()
        if (count == 0) Updates.seen(this)
    }

    override fun onDestroy() {
        worker.shutdown()
        super.onDestroy()
    }

    /** The list of recent apps does not show what the lock is for. */
    protected fun secret(on: Boolean) {
        if (Build.VERSION.SDK_INT >= 33) setRecentsScreenshotEnabled(!on)
        else window.setFlags(if (on) WindowManager.LayoutParams.FLAG_SECURE else 0, WindowManager.LayoutParams.FLAG_SECURE)
    }

    private fun open() = unlocked && (count > 1 || SystemClock.elapsedRealtime() - leftAt < GRACE)

    @SuppressLint("InflateParams")
    private fun cover() {
        unlocked = false
        covered()
        // Not only covered: a keyboard would still write into it
        under()?.visibility = View.INVISIBLE
        if (cover == null) {
            cover = LayoutInflater.from(this).inflate(R.layout.locked, null).also { view ->
                addContentView(view, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
                view.findViewById<Button>(R.id.unlock).setOnClickListener { unlock() }
            }
        }
        unlock()
    }

    /** The lock comes over this screen: what has a window of its own would be over the lock. */
    protected open fun covered() = Unit

    private fun uncover() {
        (cover?.parent as? ViewGroup)?.removeView(cover)
        cover = null
        under()?.visibility = View.VISIBLE
    }

    private fun under() = findViewById<ViewGroup>(android.R.id.content).getChildAt(0)?.takeIf { it != cover }

    private fun unlock() {
        if (asking) return
        asking = true
        confirm { yes ->
            asking = false
            if (!yes) return@confirm
            unlocked = true
            leftAt = SystemClock.elapsedRealtime()
            uncover()
        }
    }

    /** Asks for the finger, the face or the phone's own lock. */
    protected fun confirm(then: (Boolean) -> Unit) {
        // Without a lock of the phone there is nothing to ask for, and nothing that this one could add
        if (!getSystemService(KeyguardManager::class.java).isDeviceSecure) return then(true)
        val prompt = BiometricPrompt.Builder(this).setTitle(getString(R.string.app))
        if (Build.VERSION.SDK_INT >= 30) prompt.setAllowedAuthenticators(BIOMETRIC_STRONG or DEVICE_CREDENTIAL)
        else @Suppress("DEPRECATION") prompt.setDeviceCredentialAllowed(true)
        prompt.build().authenticate(
            CancellationSignal(),
            mainExecutor,
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) = then(true)

                override fun onAuthenticationError(code: Int, text: CharSequence?) = then(false)
            },
        )
    }

    // --- notifications

    private var then: ((Int?) -> Unit)? = null

    /** It is not decided yet; the answer is still to come. */
    protected val switching get() = then != null
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) begin() else answer(R.string.notes_refused)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (Alerts.on(this) && settings.server != null) Watch.start(this)
    }

    /** [then] is told what went wrong, or null. */
    protected fun notify(on: Boolean, then: (Int?) -> Unit) {
        if (!on) {
            Alerts.off(this)
            return then(null)
        }
        this.then = then
        val allowed = Build.VERSION.SDK_INT < 33 || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
        if (allowed) begin() else permission.launch(Manifest.permission.POST_NOTIFICATIONS)
    }

    private fun begin() {
        if (!Alerts.manager(this).areNotificationsEnabled()) return answer(R.string.notes_refused)
        val server = settings.server ?: return answer(ShellR.string.shell_signed_out)
        val app = applicationContext
        worker.execute {
            val problem = try {
                Alerts.begin(app, server)
                null
            } catch (_: Token.SignedOut) {
                R.string.notes_signed_out
            } catch (_: Token.Unwilling) {
                R.string.notes_unwilling
            } catch (e: IOException) {
                reason(e)
            } catch (_: GeneralSecurityException) {
                R.string.notes_keystore
            }
            runOnUiThread { answer(problem) }
        }
    }

    private fun answer(problem: Int?) {
        then?.invoke(problem)
        then = null
    }

    companion object {
        /** So long the app may be out of sight before it asks again. */
        private const val GRACE = 60_000L
        @Volatile private var count = 0

        /** Somebody sees one of the app's screens. */
        val shown get() = count > 0
        private var unlocked = false
        private var leftAt = 0L
    }
}
