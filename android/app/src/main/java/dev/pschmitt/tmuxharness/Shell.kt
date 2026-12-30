package dev.pschmitt.tmuxharness

import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.Binder
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.os.RemoteException
import dev.pschmitt.tmuxharness.shell.upTo
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import kotlin.system.exitProcess
import rikka.shizuku.Shizuku

/** Shizuku, which lets an app do what adb may, if the user allows it there. */
object Shell {
    const val MANAGER = "moe.shizuku.privileged.api"

    enum class State(val text: Int, val solve: Int?) {
        MISSING(R.string.shizuku_missing, R.string.shizuku_get),
        STOPPED(R.string.shizuku_stopped, R.string.shizuku_open),
        FORBIDDEN(R.string.shizuku_forbidden, R.string.shizuku_allow),
        READY(R.string.shizuku_ready, null),
    }

    fun state(context: Context): State = when {
        !Shizuku.pingBinder() -> if (there(context)) State.STOPPED else State.MISSING
        allowed() -> State.READY
        else -> State.FORBIDDEN
    }

    private fun there(context: Context) = try {
        context.packageManager.getPackageInfo(MANAGER, 0)
        true
    } catch (_: PackageManager.NameNotFoundException) {
        false
    }

    private fun allowed() = try {
        !Shizuku.isPreV11() && Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
    } catch (_: IllegalStateException) {
        // It ended just now
        false
    }

    /** Asks in Shizuku's own dialog. False: it was told not to ask again, so only its app can change that. */
    fun ask(): Boolean {
        if (Shizuku.isPreV11() || Shizuku.shouldShowRequestPermissionRationale()) return false
        Shizuku.requestPermission(1)
        return true
    }

    /** A new process hears of Shizuku a moment after its start. */
    fun wait(context: Context): State {
        val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (!Shizuku.pingBinder() && there(context) && System.nanoTime() < end) Thread.sleep(100)
        return state(context)
    }

    /**
     * Puts [size] bytes of [apk] in place of this app. [installer]: who is recorded to have installed it, which stays as
     * it is. [ready] is asked when all is there, right before the end, and [start] says whether to open the app again.
     * Returns only if it did not work: else Android ends this process.
     */
    fun install(context: Context, apk: InputStream, size: Long, installer: String?, start: Boolean, ready: () -> Boolean) {
        val args = Shizuku.UserServiceArgs(ComponentName(context, ShellInstaller::class.java))
            .daemon(false).processNameSuffix("installer").version(BuildConfig.VERSION_CODE)
        val bound = CompletableFuture<IBinder>()
        val line = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, service: IBinder) {
                bound.complete(service)
            }

            override fun onServiceDisconnected(name: ComponentName) {
                bound.completeExceptionally(IOException("Shizuku ended"))
            }
        }
        try {
            Shizuku.bindUserService(args, line)
            val shell = bound.get(20, TimeUnit.SECONDS)
            val (mine, its) = ParcelFileDescriptor.createPipe().let { it[1] to it[0] }
            val session = CompletableFuture.supplyAsync {
                its.use { from ->
                    shell.call(ShellInstaller.WRITE) {
                        writeLong(size)
                        writeString(installer)
                        from.writeToParcel(this, 0)
                    }
                }
            }
            var whole = false
            try {
                ParcelFileDescriptor.AutoCloseOutputStream(mine).use { apk.copyTo(it) }
                whole = true
            } finally {
                val id = try {
                    session.get(60, TimeUnit.SECONDS)
                } catch (e: ExecutionException) {
                    throw IOException(e.cause?.message, e)
                }
                if (!whole || !ready()) shell.call(ShellInstaller.DROP) { writeString(id) }
                else shell.call(ShellInstaller.COMMIT) {
                    writeString(id)
                    writeInt(if (start) 1 else 0)
                }
            }
        } catch (e: TimeoutException) {
            throw IOException("Shizuku does not answer", e)
        } catch (e: RemoteException) {
            throw IOException("Shizuku ended", e)
        } catch (e: IllegalStateException) {
            throw IOException("Shizuku ended", e)
        } catch (e: ExecutionException) {
            throw IOException(e.cause?.message, e)
        } finally {
            try {
                Shizuku.unbindUserService(args, line, true)
            } catch (_: IllegalStateException) {
                // It is gone, and the process with it
            }
        }
    }

    private fun IBinder.call(what: Int, say: Parcel.() -> Unit): String {
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        try {
            data.writeInterfaceToken(ShellInstaller.NAME)
            data.say()
            transact(what, data, reply, 0)
            val problem = reply.readString()
            if (problem != null) throw IOException(problem)
            return reply.readString().orEmpty()
        } finally {
            data.recycle()
            reply.recycle()
        }
    }
}

/**
 * Runs as the shell user, in a process that Shizuku starts for this app only. It can put another version in place of this
 * very app, and nothing else: no command and no name comes from outside.
 */
class ShellInstaller : Binder() {
    override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
        // How Shizuku asks it to go
        if (code == END) exitProcess(0)
        if (code !in listOf(WRITE, DROP, COMMIT)) return super.onTransact(code, data, reply, flags)
        data.enforceInterface(NAME)
        val answer = try {
            when (code) {
                WRITE -> write(data.readLong(), data.readString(), ParcelFileDescriptor.CREATOR.createFromParcel(data))
                DROP -> pm("install-abandon", id(data))
                else -> commit(id(data), data.readInt() == 1)
            }
        } catch (e: IOException) {
            reply?.writeString(e.message ?: "It failed")
            return true
        }
        reply?.writeString(null)
        reply?.writeString(answer)
        return true
    }

    private fun id(data: Parcel) = data.readString()?.takeIf { Regex("\\d+").matches(it) } ?: throw IOException("No session")

    private fun write(size: Long, installer: String?, apk: ParcelFileDescriptor): String {
        val by = installer?.takeIf { Regex("[A-Za-z0-9_.]+").matches(it) }?.let { arrayOf("-i", it) } ?: emptyArray()
        val made = pm("install-create", "-r", "-S", "$size", *by)
        val id = Regex("\\[(\\d+)]").find(made)?.groupValues?.get(1) ?: throw IOException(made)
        try {
            pm("install-write", "-S", "$size", id, "base", "-", from = ParcelFileDescriptor.AutoCloseInputStream(apk))
        } catch (e: IOException) {
            pm("install-abandon", id)
            throw e
        }
        return id
    }

    /** In a process of its own: Shizuku ends this one with the old app, and somebody has to open the new one. */
    private fun commit(id: String, start: Boolean): String {
        val open = if (start) "am start -n ${BuildConfig.APPLICATION_ID}/${MainActivity::class.java.name} >/dev/null 2>&1" else ":"
        return run(listOf("setsid", "sh", "-c", "said=\$(pm install-commit $id 2>&1); ok=\$?; [ \$ok != 0 ] || $open; echo \"\$said\"; exit \$ok"), null)
    }

    private fun pm(vararg words: String, from: InputStream? = null) = run(listOf("pm", *words), from)

    private fun run(words: List<String>, from: InputStream?): String {
        val process = ProcessBuilder(words).redirectErrorStream(true).start()
        val cut = try {
            process.outputStream.use { to -> from?.use { it.copyTo(to) } }
            null
        } catch (e: IOException) {
            // What the command says about it tells more
            e
        }
        val said = process.inputStream.use { it.upTo(8192) }.decodeToString().trim()
        if (process.waitFor() != 0 || cut != null) throw IOException(said.ifEmpty { cut?.message ?: "It failed" })
        return said
    }

    companion object {
        const val NAME = "dev.pschmitt.tmuxharness.ShellInstaller"
        const val WRITE = 1
        const val DROP = 2
        const val COMMIT = 3
        private const val END = 16777115
    }
}
