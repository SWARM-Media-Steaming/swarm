package app.swarm.tv.core.client

import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.signal.SignalMessage
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * The signaling service is shared with strangers on the public demo, so a
 * peer's messages must never be able to exhaust the TV. These tests run the
 * real client against a stand-in service that sends too much.
 */
class SignalingClientInboundTest {
    private lateinit var server: MockWebServer
    private var client: SignalingClient? = null

    /** Counted down once the service saw the client finish the close handshake, i.e. after every frame was delivered. */
    private val sessionOver = CountDownLatch(1)

    @BeforeEach
    fun setUp() {
        server = MockWebServer().also { it.start() }
    }

    @AfterEach
    fun tearDown() {
        client?.close()
        server.shutdown()
    }

    /** Accepts the hello, then sends [frames] and closes the session. */
    private fun serviceSending(frames: List<String>) {
        server.enqueue(
            MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, text: String) {
                    webSocket.send(
                        SwarmJson.encodeToString<SignalMessage>(
                            SignalMessage.HelloAck("session", "203.0.113.7:4000", emptyList()),
                        ),
                    )
                    frames.forEach(webSocket::send)
                    webSocket.close(1000, null)
                }

                override fun onOpen(webSocket: WebSocket, response: Response) = Unit

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = sessionOver.countDown()

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = sessionOver.countDown()
            }),
        )
    }

    private fun error(code: String, message: String = "m") =
        SwarmJson.encodeToString<SignalMessage>(SignalMessage.Error(code, message))

    private suspend fun connectAndDrain(): List<String> {
        val (signaling, inbound) = SignalingClient.connect(server.url("/").toString(), "token", "device")
        client = signaling
        // Read only once everything has arrived. Reading while the flood is still
        // landing lets the test keep pace with it and see more than the queue holds.
        assertTrue(sessionOver.await(20, TimeUnit.SECONDS), "the service never finished sending")
        return withTimeout(20_000) { inbound.codes() }
    }

    private suspend fun ReceiveChannel<SignalMessage>.codes(): List<String> {
        val codes = mutableListOf<String>()
        for (message in this) codes += (message as SignalMessage.Error).code
        return codes
    }

    @Test
    fun `a peer flooding the TV leaves a bounded queue that ends with the newest message`() = runBlocking {
        val flood = (0 until INBOUND_QUEUE_CAPACITY * 20).map { error("flood-$it") }
        serviceSending(flood + error("last"))

        val received = connectAndDrain()

        assertTrue(received.size <= INBOUND_QUEUE_CAPACITY, "kept ${received.size} of ${flood.size + 1}")
        assertEquals("last", received.last())
    }

    @Test
    fun `an oversized frame is ignored and later frames still arrive`() = runBlocking {
        serviceSending(
            listOf(
                error("huge", "x".repeat(MAX_SIGNAL_FRAME_CHARS + 1)),
                error("after"),
            ),
        )

        assertEquals(listOf("after"), connectAndDrain())
    }
}
