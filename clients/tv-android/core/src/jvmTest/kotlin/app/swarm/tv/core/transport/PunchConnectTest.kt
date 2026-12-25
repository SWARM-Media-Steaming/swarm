package app.swarm.tv.core.transport

import app.swarm.tv.core.client.SignalingClient
import app.swarm.tv.core.peer.PeerResponseHeader
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.signal.Candidate
import app.swarm.tv.core.signal.CandidateKind
import app.swarm.tv.core.signal.SignalMessage
import app.swarm.tv.core.signal.SignalPayload
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.security.KeyStore
import kotlin.concurrent.thread
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.Timeout
import tech.kwik.core.QuicConnection
import tech.kwik.core.QuicStream
import tech.kwik.core.server.ApplicationProtocolConnection
import tech.kwik.core.server.ApplicationProtocolConnectionFactory
import tech.kwik.core.server.ServerConnectionConfig
import tech.kwik.core.server.ServerConnector

/**
 * The TV's side of connecting away from home, against a stand-in media server
 * that answers the offer, punches, and serves over real QUIC on loopback.
 */
class PunchConnectTest {
    private val server = TestIdentity.generate("server")
    private val tv = TestIdentity.generate("tv")
    private val signalingService = MockWebServer()
    private val connectors = mutableListOf<ServerConnector>()

    @AfterEach
    fun tearDown() {
        connectors.forEach { it.close() }
        signalingService.shutdown()
    }

    /** Serves QUIC on [socket], answering every request with status 200. */
    private fun serve(socket: DatagramSocket, identity: TestIdentity = server) {
        val keyStore = KeyStore.getInstance("PKCS12").apply {
            load(null, null)
            setKeyEntry("server", identity.privateKey, "pw".toCharArray(), arrayOf(identity.certificate))
        }
        val connector = ServerConnector.builder()
            .withPort(socket.localPort)
            .withSocket(socket)
            .withKeyStore(keyStore, "server", "pw".toCharArray(), "secp256r1")
            .withConfiguration(ServerConnectionConfig.builder().maxOpenPeerInitiatedBidirectionalStreams(10).build())
            .withLogger(tech.kwik.core.log.NullLogger())
            .build()
        connector.registerApplicationProtocol(PEER_ALPN, object : ApplicationProtocolConnectionFactory {
            override fun createConnection(protocol: String, quicConnection: QuicConnection) =
                object : ApplicationProtocolConnection {
                    override fun acceptPeerInitiatedStream(stream: QuicStream) {
                        thread(isDaemon = true) {
                            val header = SwarmJson.encodeToString(PeerResponseHeader(status = 200, len = 0))
                            stream.outputStream.use { it.write("$header\n".toByteArray()) }
                        }
                    }
                }
        })
        connector.start()
        synchronized(connectors) { connectors += connector }
    }

    /**
     * A media server with [forwardedPort] open on its router. With
     * [punchable] false its network drops every punched packet.
     */
    private fun answerOffers(forwardedPort: Int?, punchable: Boolean) {
        signalingService.enqueue(
            MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                private fun WebSocket.sendMessage(message: SignalMessage) {
                    send(SwarmJson.encodeToString(message))
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(code, null)
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    val message = SwarmJson.decodeFromString<SignalMessage>(text)
                    if (message is SignalMessage.Hello) {
                        webSocket.sendMessage(SignalMessage.HelloAck("session", "127.0.0.1:4000", emptyList()))
                    }
                    val offer = (message as? SignalMessage.Signal)?.payload as? SignalPayload.Offer ?: return
                    val socket = DatagramSocket(0)
                    val candidates = buildList {
                        add(Candidate(CandidateKind.LAN, "127.0.0.1", socket.localPort))
                        forwardedPort?.let { add(Candidate(CandidateKind.FORWARDED, "127.0.0.1", it)) }
                    }
                    fun reply(payload: SignalPayload) =
                        webSocket.sendMessage(SignalMessage.Signal(from = "server", to = "tv-device", payload = payload))
                    reply(SignalPayload.Answer(offer.punchId, candidates, server.fingerprint))
                    if (!punchable) return
                    thread(isDaemon = true) {
                        val tvPort = offer.candidates.first { it.kind == CandidateKind.LAN }.port
                        runBlocking { punch(socket, listOf(InetSocketAddress("127.0.0.1", tvPort))) }
                        serve(socket)
                        reply(SignalPayload.Punched(offer.punchId, true))
                    }
                }
            }),
        )
    }

    private fun connect(): PeerQuicClient = runBlocking {
        val (signaling, signals) =
            SignalingClient.connect(signalingService.url("/").toString(), "token", "tv-device")
        try {
            withTimeout(30_000) {
                initiatePunchConnection(
                    signaling = signaling,
                    signalRx = signals,
                    reflectorAddr = InetSocketAddress("127.0.0.1", 9), // nobody there
                    peerDeviceId = "server",
                    ownFingerprint = tv.fingerprint,
                    clientCertificate = tv.certificate,
                    clientKey = tv.privateKey,
                    expectedFingerprint = server.fingerprint,
                )
            }
        } finally {
            signaling.close()
        }
    }

    @Test
    @Timeout(60)
    fun `connects whichever way is open`() {
        val open = DatagramSocket(0).also { serve(it) }.localPort
        val wrongServer = DatagramSocket(0).also { serve(it, TestIdentity.generate("other")) }.localPort
        DatagramSocket(0).use { dead -> // takes packets and never answers
            data class Case(val name: String, val forwardedPort: Int?, val punchable: Boolean)
            val cases = listOf(
                Case("an older server, or a closed router", null, punchable = true),
                Case("only the router's port works", open, punchable = false),
                Case("the router's port is dead", dead.localPort, punchable = true),
                Case("the router's port leads to another server", wrongServer, punchable = true),
            )
            for (case in cases) {
                answerOffers(case.forwardedPort, case.punchable)
                connect().use { connection ->
                    assertEquals(200, connection.request("/").header.status, case.name)
                }
            }
        }
    }

    @Test
    @Timeout(60)
    fun `reports the failed punch when nothing works`() {
        DatagramSocket(0).use { dead ->
            answerOffers(dead.localPort, punchable = false)
            assertThrows(PunchError.NoResponse::class.java) { connect() }
        }
    }

    @Test
    @Timeout(60)
    fun `a connection that comes second is closed`() {
        class Connection : AutoCloseable {
            @Volatile var closed = false
            override fun close() {
                closed = true
            }
        }
        val first = Connection()
        val second = Connection()
        val winner = runBlocking {
            firstToConnect(
                {
                    Thread.sleep(300) // a blocking dial, which cancelling does not stop
                    second
                },
                { first },
            )
        }
        assertTrue(winner === first && !first.closed)
        while (!second.closed) Thread.sleep(10)
    }
}
