package app.swarm.tv.core.client

import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.signal.SignalMessage
import kotlinx.coroutines.CompletableDeferred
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
import org.junit.jupiter.api.Assertions.assertIterableEquals
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test

/**
 * The signaling service is shared with strangers on the public demo, so a
 * peer's messages must never be able to exhaust the TV. These tests run the
 * real client against a stand-in service that sends too much.
 */
class SignalingClientInboundTest {
    private lateinit var server: MockWebServer
    private var client: SignalingClient? = null

    @BeforeEach
    fun setUp() {
        server = MockWebServer().also { it.start() }
    }

    @AfterEach
    fun tearDown() {
        client?.close()
        server.shutdown()
    }

    private suspend fun receiveAfterClose(frames: List<String>): List<String> {
        val sessionClosed = CompletableDeferred<Unit>()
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

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    sessionClosed.complete(Unit)
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    sessionClosed.completeExceptionally(t)
                }
            }),
        )
        val (signaling, inbound) = SignalingClient.connect(server.url("/").toString(), "token", "device")
        client = signaling
        return withTimeout(20_000) {
            // The client replies to the close only after processing every frame.
            // Reading earlier would free queue slots while the flood is still arriving.
            sessionClosed.await()
            inbound.codes()
        }
    }

    private fun error(code: String, message: String = "m") =
        SwarmJson.encodeToString<SignalMessage>(SignalMessage.Error(code, message))

    private suspend fun ReceiveChannel<SignalMessage>.codes(): List<String> {
        val codes = mutableListOf<String>()
        for (message in this) codes += (message as SignalMessage.Error).code
        return codes
    }

    @Test
    fun `a peer flooding the TV leaves a bounded queue that ends with the newest message`() = runBlocking {
        val flood = List(INBOUND_QUEUE_CAPACITY * 20) { "flood-$it" } + "last"

        val received = receiveAfterClose(flood.map { error(it) })

        assertIterableEquals(flood.takeLast(INBOUND_QUEUE_CAPACITY), received)
    }

    @Test
    fun `one message over capacity evicts only the oldest message`() = runBlocking {
        val codes = List(INBOUND_QUEUE_CAPACITY + 1) { "message-$it" }

        val received = receiveAfterClose(codes.map { error(it) })

        assertIterableEquals(codes.drop(1), received)
    }

    @Test
    fun `an oversized frame is ignored and later frames still arrive`() = runBlocking {
        val received = receiveAfterClose(
            listOf(
                error("huge", "x".repeat(MAX_SIGNAL_FRAME_CHARS + 1)),
                error("after"),
            ),
        )

        assertEquals(listOf("after"), received)
    }
}
