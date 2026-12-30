package dev.pschmitt.tmuxharness.shell

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import android.os.ParcelFileDescriptor
import java.io.IOException
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.thread
import kotlin.concurrent.withLock
import kotlin.math.log10
import kotlin.math.sqrt

/** Speech as it is spoken: 16 kHz, one channel, 16 bits. */
interface Sound {
    /** False: there is none to have. */
    fun open(): Boolean

    /** Waits until all of [into] is there; false: it is over. */
    fun read(into: ShortArray): Boolean

    /** From another thread: ends a [read] too. */
    fun close()

    companion object {
        const val RATE = 16_000
    }
}

/** The phone's microphone, or that of a connected headset if [headset]. The caller has the permission. */
internal class Microphone(private val context: Context, private val headset: Boolean) : Sound {
    private var record: AudioRecord? = null
    private val audio = context.getSystemService(AudioManager::class.java)

    @Volatile
    private var over = false
    private var routed = false

    @SuppressLint("MissingPermission")
    override fun open(): Boolean {
        val room = AudioRecord.getMinBufferSize(Sound.RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        if (room <= 0) return false
        val new = try {
            AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, Sound.RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, maxOf(room, Sound.RATE))
        } catch (_: RuntimeException) {
            return false
        }
        if (headset) route(new)
        try {
            if (new.state == AudioRecord.STATE_INITIALIZED) new.startRecording()
        } catch (_: IllegalStateException) {
            // Below, as it does not record
        }
        if (new.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
            new.release()
            unroute()
            return false
        }
        record = new
        return true
    }

    /** A Bluetooth headset gives its microphone only to who asks for it as for a call. */
    private fun route(record: AudioRecord) {
        if (Build.VERSION.SDK_INT < 31) return
        try {
            val worn = audio.availableCommunicationDevices.firstOrNull { it.type in WORN } ?: return
            routed = audio.setCommunicationDevice(worn)
            if (routed) audio.getDevices(AudioManager.GET_DEVICES_INPUTS).firstOrNull { it.type == worn.type }?.let(record::setPreferredDevice)
        } catch (_: RuntimeException) {
            // The app may not, or the headset went: the phone's own then
        }
    }

    private fun unroute() {
        if (!routed || Build.VERSION.SDK_INT < 31) return
        routed = false
        audio.clearCommunicationDevice()
    }

    override fun read(into: ShortArray): Boolean {
        val from = record ?: return false
        var got = 0
        while (got < into.size && !over) {
            val more = from.read(into, got, into.size - got)
            if (more <= 0) break
            got += more
        }
        if (got == into.size) return true
        from.release()
        record = null
        unroute()
        return false
    }

    override fun close() {
        over = true
    }

    private companion object {
        val WORN = if (Build.VERSION.SDK_INT >= 31) setOf(AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_BLUETOOTH_SCO) else emptySet()
    }
}

/**
 * A [Sound] that is being recorded in memory, for a recognizer that is given it. What is not understood yet is kept, so
 * that another go of the recognizer begins where the last one left off, and no word is lost.
 */
internal class Tape(private val sound: Sound, private val level: (Float) -> Unit, private val failed: () -> Unit) {
    private val lock = ReentrantLock()
    private val more = lock.newCondition()
    private val parts = ArrayDeque<ByteArray>()

    /** The number of the first of [parts]. */
    private var first = 0
    private var over = false

    /** The part that is recorded next. */
    val now: Int get() = lock.withLock { first + parts.size }

    /** The part that the recognizer is given next. */
    @Volatile
    var poured = 0
        private set

    /** The part in which that time was, in ms from the one that the pouring began with. */
    fun partAt(from: Int, ms: Long) = (from + ms * Sound.RATE / 1000 / PART).toInt().coerceAtMost(poured)

    fun roll() {
        thread(name = "ear") {
            if (!sound.open()) {
                end()
                return@thread failed()
            }
            val part = ShortArray(PART)
            while (sound.read(part)) {
                level(loudness(part))
                val bytes = ByteArray(PART * 2) { (part[it / 2].toInt() shr 8 * (it % 2)).toByte() }
                lock.withLock {
                    parts += bytes
                    if (parts.size > MOST) forget(first + parts.size - MOST)
                    more.signalAll()
                }
            }
            end()
        }
    }

    private fun end() = lock.withLock {
        over = true
        more.signalAll()
    }

    /** Nothing more is recorded; what is there still reaches the recognizer. */
    fun stop() = sound.close()

    /** What was recorded before that part is not needed any more. */
    fun forget(part: Int) = lock.withLock {
        while (first < part && parts.isNotEmpty()) {
            parts.removeFirst()
            first++
        }
    }

    /** The other end of it, from that part on; whoever closes that one ends the pouring. What is late already comes [faster]. */
    fun pour(from: Int, faster: Double): ParcelFileDescriptor {
        val (there, here) = ParcelFileDescriptor.createPipe()
        thread(name = "ear-pour") {
            var next = from
            poured = from
            try {
                ParcelFileDescriptor.AutoCloseOutputStream(here).use { out ->
                    while (true) {
                        val part = lock.withLock {
                            while (next >= first + parts.size && !over) more.await()
                            next = maxOf(next, first)
                            parts.getOrNull(next++ - first)
                        } ?: break
                        out.write(part)
                        poured = next
                        // Not all of it in one go: that is more than some recognizers can take, and nobody could tell how far they are
                        if (now - next > BEHIND) Thread.sleep((50 / faster).toLong())
                    }
                }
            } catch (_: IOException) {
                // The recognizer has enough
            }
        }
        return there
    }

    companion object {
        /** 50 ms. */
        const val PART = Sound.RATE / 20

        private const val BEHIND = 4

        /** Half a minute. */
        private const val MOST = 600

        /** From a quiet room to a raised voice. */
        fun loudness(part: ShortArray): Float {
            val power = part.sumOf { it.toDouble() * it } / part.size
            return ((20 * log10(sqrt(power) / Short.MAX_VALUE + 1e-6) + 55) / 40).coerceIn(0.0, 1.0).toFloat()
        }
    }
}
