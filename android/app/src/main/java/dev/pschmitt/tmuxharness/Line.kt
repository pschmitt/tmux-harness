package dev.pschmitt.tmuxharness

import android.os.SystemClock
import dev.pschmitt.tmuxharness.shell.Server
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URI
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import java.util.zip.DataFormatException
import java.util.zip.Inflater
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

/**
 * The one connection for news of all hosts (docs/app-api.md, "The stream"): a WebSocket whose messages together are
 * one deflate stream. A client of its own and not a library's, as those do not tell of the gateway's pings, and by
 * them alone it is known that a silent connection still works.
 */
class Line(
    private val server: Server,
    private val token: String,
    private val path: String,
    private val heard: (String) -> Unit,
    /** The connection is over; the status with which it was refused, or 0. */
    private val ended: (Int) -> Unit,
) {
    private class Refused(val status: Int) : IOException("HTTP $status")

    @Volatile private var socket: Socket? = null

    @Volatile private var closed = false

    @Volatile var open = false
        private set

    /** Of the last sign of life, by [SystemClock.elapsedRealtime]. */
    @Volatile var heardAt = SystemClock.elapsedRealtime()
        private set

    fun start() = Thread({
        val status = try {
            run()
            0
        } catch (e: Refused) {
            e.status
        } catch (_: IOException) {
            0
        } catch (_: DataFormatException) {
            0
        }
        val wanted = !closed
        close()
        if (wanted) ended(status)
    }, "line").start()

    fun close() {
        closed = true
        open = false
        // TLS says goodbye over the network, and Android ends an app that does so on its main thread
        val socket = socket ?: return
        Thread({
            try {
                socket.close()
            } catch (_: IOException) {
                // It is gone either way
            }
        }, "line's end").start()
    }

    /** Something short to the gateway. From a thread that may wait. */
    fun say(text: String) = send(Companion.frameOf(1, text.toByteArray()))

    @Synchronized
    private fun send(frame: ByteArray) {
        if (!open) return
        try {
            socket?.outputStream?.write(frame)
        } catch (_: IOException) {
            // The reader hears of it too
        }
    }

    private fun run() {
        val uri = URI(server.origin)
        val port = if (uri.port == -1) 443 else uri.port
        val tls = connect(uri.host.trim('[', ']'), port)
        if (closed) throw IOException("closed")
        val input = DataInputStream(BufferedInputStream(tls.inputStream))
        val key = Base64.getEncoder().encodeToString(ByteArray(16).also(SecureRandom()::nextBytes))
        tls.outputStream.write(
            (
                "GET $path HTTP/1.1\r\nHost: ${uri.rawAuthority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
                    "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: $key\r\nAuthorization: Bearer $token\r\n\r\n"
            ).toByteArray(),
        )
        val status = line(input).split(' ').getOrNull(1)?.toIntOrNull() ?: throw IOException("no HTTP")
        var accept = ""
        while (true) {
            val header = line(input).ifEmpty { break }
            if (header.substringBefore(':').equals("sec-websocket-accept", ignoreCase = true)) accept = header.substringAfter(':').trim()
        }
        if (status != 101) throw Refused(status)
        if (accept != acceptOf(key)) throw IOException("no WebSocket")
        // The phone sleeps through this; the service has an alarm for that
        tls.soTimeout = 0
        heardAt = SystemClock.elapsedRealtime()
        open = true
        read(input)
    }

    private fun connect(host: String, port: Int): SSLSocket {
        var trouble: IOException? = null
        for (address in InetAddress.getAllByName(host)) {
            if (closed) break
            val plain = Socket()
            socket = plain
            try {
                plain.connect(InetSocketAddress(address, port), 10_000)
                plain.soTimeout = 20_000
                val tls = (SSLSocketFactory.getDefault() as SSLSocketFactory).createSocket(plain, host, port, true) as SSLSocket
                socket = tls
                // Without it nobody looks whether the certificate is this server's
                tls.sslParameters = tls.sslParameters.apply { endpointIdentificationAlgorithm = "HTTPS" }
                tls.startHandshake()
                return tls
            } catch (e: IOException) {
                trouble = e
                plain.close()
            }
        }
        throw trouble ?: IOException("closed")
    }

    private fun read(input: DataInputStream) {
        val inflater = Inflater(true)
        val message = ByteArrayOutputStream()
        var kind = 0
        try {
            while (true) {
                val frame = frameOf(input)
                heardAt = SystemClock.elapsedRealtime()
                when (frame.kind) {
                    0, 1, 2 -> {
                        if (frame.kind != 0) kind = frame.kind
                        if (message.size() + frame.data.size > MOST) throw IOException("too much")
                        message.write(frame.data)
                        if (!frame.last) continue
                        val bytes = message.toByteArray()
                        message.reset()
                        heard((if (kind == 2) inflated(inflater, bytes) else bytes).decodeToString())
                    }

                    8 -> return
                    9 -> send(frameOf(10, frame.data))
                }
            }
        } finally {
            inflater.end()
        }
    }

    companion object {
        private const val MOST = 32 * 1024 * 1024

        class Frame(val kind: Int, val last: Boolean, val data: ByteArray)

        fun acceptOf(key: String): String = Base64.getEncoder()
            .encodeToString(MessageDigest.getInstance("SHA-1").digest((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").toByteArray()))

        /** The next one of the server, whose frames have no mask. */
        fun frameOf(input: DataInputStream): Frame {
            val head = input.readUnsignedByte()
            val second = input.readUnsignedByte()
            val length = when (val short = second and 0x7f) {
                126 -> input.readUnsignedShort().toLong()
                127 -> input.readLong()
                else -> short.toLong()
            }
            if (second and 0x80 != 0 || head and 0x70 != 0 || length !in 0..MOST) throw IOException("not a frame")
            return Frame(head and 0x0f, head and 0x80 != 0, ByteArray(length.toInt()).also(input::readFully))
        }

        /** A short one of the client, with the mask that the protocol wants. */
        fun frameOf(kind: Int, data: ByteArray): ByteArray {
            require(data.size < 126)
            val mask = ByteArray(4).also(SecureRandom()::nextBytes)
            val masked = ByteArray(data.size) { (data[it].toInt() xor mask[it % 4].toInt()).toByte() }
            return byteArrayOf((0x80 or kind).toByte(), (0x80 or data.size).toByte()) + mask + masked
        }

        /** The next part of the stream: each ends where all of it can be read. */
        fun inflated(inflater: Inflater, bytes: ByteArray): ByteArray {
            val out = ByteArrayOutputStream(bytes.size * 4)
            val part = ByteArray(16 * 1024)
            inflater.setInput(bytes)
            while (true) {
                val n = inflater.inflate(part)
                if (n == 0) return out.toByteArray()
                out.write(part, 0, n)
                if (out.size() > MOST) throw IOException("too much")
            }
        }

        private fun line(input: DataInputStream): String {
            val out = StringBuilder()
            while (true) {
                val c = input.read()
                if (c < 0) throw EOFException()
                if (c == '\n'.code) return out.toString().trimEnd('\r')
                if (out.length > 8192) throw IOException("too long")
                out.append(c.toChar())
            }
        }
    }
}
