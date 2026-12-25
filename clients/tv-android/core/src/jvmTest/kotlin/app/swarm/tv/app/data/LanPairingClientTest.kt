package app.swarm.tv.app.data

import java.net.InetAddress
import java.net.ServerSocket
import kotlin.concurrent.thread
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Test

class LanPairingClientTest {
    /** The error is shown on screen and logged. */
    @Test
    fun `a reply that cannot be read fails without repeating its token`() {
        ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { listener ->
            thread(isDaemon = true) {
                listener.accept().use { socket ->
                    socket.getInputStream().bufferedReader().readLine()
                    val reply = """{"ok":true,"code":"1","poll_token":"poll-5ecret","expires_in_seconds":{}}"""
                    socket.getOutputStream().write("$reply\n".toByteArray())
                }
            }
            val server = LanServer("studio", "Studio", "127.0.0.1", listener.localPort, listener.localPort, "a".repeat(64))

            val error = runBlocking { LanPairingClient().beginPairing(server, "Pixel 9", "b".repeat(64)) }.exceptionOrNull()!!

            assertFalse("5ecret" in error.stackTraceToString(), error.toString())
        }
    }
}
