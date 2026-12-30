package dev.pschmitt.tmuxharness

import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.webkit.CookieManager
import androidx.core.content.edit
import dev.pschmitt.tmuxharness.shell.Server
import dev.pschmitt.tmuxharness.shell.request
import dev.pschmitt.tmuxharness.shell.upTo
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONException
import org.json.JSONObject

/**
 * What the app hears of the agents with while its page is closed: a token of its own, one of the *Connected apps* in
 * the page's settings (docs/app-api.md, "Signing in"). It is kept encrypted, with a key that does not leave the phone's
 * keystore, and only as long as notifications are on.
 */
class Token(context: Context) {
    private val kept = context.getSharedPreferences("token", Context.MODE_PRIVATE)

    val there get() = kept.contains("token")

    fun read(): String? = try {
        val bytes = Base64.decode(kept.getString("token", null) ?: return null, Base64.NO_WRAP)
        cipher(Cipher.DECRYPT_MODE, GCMParameterSpec(128, bytes, 0, IV)).doFinal(bytes, IV, bytes.size - IV).decodeToString()
    } catch (_: GeneralSecurityException) {
        // The key is gone, as after a restore of another phone
        null
    } catch (_: IllegalArgumentException) {
        null
    }

    fun write(token: String) {
        val cipher = cipher(Cipher.ENCRYPT_MODE, null)
        kept.edit(commit = true) { putString("token", Base64.encodeToString(cipher.iv + cipher.doFinal(token.toByteArray()), Base64.NO_WRAP)) }
    }

    fun forget() {
        kept.edit(commit = true) { clear() }
        try {
            store().deleteEntry(KEY)
        } catch (_: GeneralSecurityException) {
            // Nothing is encrypted with it any more
        }
    }

    private fun store() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun cipher(mode: Int, with: GCMParameterSpec?): Cipher {
        val key = store().getKey(KEY, null) as SecretKey? ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(
                KeyGenParameterSpec.Builder(KEY, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .build(),
            )
            generateKey()
        }
        return Cipher.getInstance("AES/GCM/NoPadding").apply { if (with == null) init(mode, key) else init(mode, key, with) }
    }

    companion object {
        private const val KEY = "token"
        private const val IV = 12

        /** Gets one for this phone with the session of the page. From a thread that may wait. */
        fun get(server: Server): String {
            val cookies = CookieManager.getInstance().getCookie(server.origin) ?: throw SignedOut()
            val code = server.request("/auth/apps/code", "{}", cookies) { it.answer("code") }
            val name = "tmux-harness, ${Build.MODEL}"
            return server.request("/app/v1/pair", JSONObject(mapOf("code" to code, "name" to name)).toString()) { it.answer("token") }
        }

        fun end(server: Server, token: String) {
            server.request("/app/v1/unpair", "{}", token = token) { it.responseCode }
        }

        private fun java.net.HttpURLConnection.answer(key: String): String {
            if (responseCode == 401 || responseCode in 300..399) throw SignedOut()
            if (responseCode != 200) throw Unwilling()
            return try {
                JSONObject(inputStream.use { it.upTo(64 * 1024) }.decodeToString()).getString(key)
            } catch (_: JSONException) {
                throw Unwilling()
            }
        }
    }

    class SignedOut : IOException()

    /** This gateway has no way for apps. */
    class Unwilling : IOException()
}
