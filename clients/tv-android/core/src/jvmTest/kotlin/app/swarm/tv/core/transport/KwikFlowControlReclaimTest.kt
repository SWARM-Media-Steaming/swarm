package app.swarm.tv.core.transport

import app.swarm.tv.core.peer.PeerResponseHeader
import app.swarm.tv.core.rest.SwarmJson
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.net.DatagramSocket
import java.security.KeyStore
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlinx.serialization.encodeToString
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.Timeout
import tech.kwik.core.QuicConnection
import tech.kwik.core.QuicStream
import tech.kwik.core.server.ApplicationProtocolConnection
import tech.kwik.core.server.ApplicationProtocolConnectionFactory
import tech.kwik.core.server.ServerConnectionConfig
import tech.kwik.core.server.ServerConnector

/**
 * Regression test for issue #556: closing a response body before it is fully
 * read must give the discarded bytes back to the connection flow-control
 * window. kwik's stock window is 2.5 MB, so the ~25 aborted 1 MB responses
 * below used to exhaust it and wedge the connection until the 30s read
 * timeout. The server side is kwik's own server (the leak is in the
 * *client's* receive path, which is what is exercised); the real-quinn
 * variant lives in [PeerQuicClientInteropTest].
 */
class KwikFlowControlReclaimTest {
    private var connector: ServerConnector? = null
    private var serverFingerprint: String = ""
    private val bodyWritten = CountDownLatch(1)

    @BeforeEach
    fun setUp() {
        configureKwikStreamReadTimeout()
    }

    @AfterEach
    fun tearDown() {
        connector?.close()
    }

    private fun startServer(bodyBytes: Int): Int {
        val identity = TestIdentity.generate("kwik-server")
        val keyStore = KeyStore.getInstance("PKCS12").apply {
            load(null, null)
            setKeyEntry("server", identity.privateKey, "pw".toCharArray(), arrayOf(identity.certificate))
        }
        serverFingerprint = identity.fingerprint
        val datagramSocket = DatagramSocket(0, java.net.InetAddress.getLoopbackAddress())
        val server = ServerConnector.builder()
            .withPort(datagramSocket.localPort)
            .withSocket(datagramSocket)
            .withKeyStore(keyStore, "server", "pw".toCharArray(), "secp256r1")
            .withConfiguration(
                ServerConnectionConfig.builder()
                    .maxOpenPeerInitiatedBidirectionalStreams(100)
                    .maxConnectionBufferSize(64L * 1024 * 1024)
                    .maxBidirectionalStreamBufferSize(1024L * 1024)
                    .build(),
            )
            .withLogger(tech.kwik.core.log.NullLogger())
            .build()
        server.registerApplicationProtocol(PEER_ALPN, object : ApplicationProtocolConnectionFactory {
            override fun createConnection(protocol: String, quicConnection: QuicConnection) =
                object : ApplicationProtocolConnection {
                    override fun acceptPeerInitiatedStream(stream: QuicStream) {
                        thread(isDaemon = true) { serve(stream, bodyBytes) }
                    }
                }
        })
        server.start()
        connector = server
        return datagramSocket.localPort
    }

    private fun serve(stream: QuicStream, bodyBytes: Int) {
        runCatching {
            val request = readLine(stream.inputStream)
            // Read the request side to its FIN so kwik closes it and frees the stream slot.
            while (stream.inputStream.read() >= 0) { /* drain */ }
            val tiny = request.contains("tiny")
            val len = if (tiny) 16 else bodyBytes
            val header = SwarmJson.encodeToString(PeerResponseHeader(status = 200, len = len.toLong())) + "\n"
            stream.outputStream.use { out ->
                out.write(header.toByteArray())
                val chunk = ByteArray(16 * 1024) { 7 }
                var left = len
                while (left > 0) {
                    val n = minOf(left, chunk.size)
                    out.write(chunk, 0, n)
                    left -= n
                }
            }
            if (!tiny) bodyWritten.countDown()
        }
    }

    private fun readLine(input: InputStream): String {
        val buffer = ByteArrayOutputStream()
        while (true) {
            val b = input.read()
            if (b < 0 || b == '\n'.code) break
            buffer.write(b)
        }
        return buffer.toString(Charsets.UTF_8.name())
    }

    /**
     * Issue #642: the server may only have one stream window in flight, so
     * with kwik's 250 KB a transfer crawled at 250 KB per round trip. Nothing
     * is read here, so the server finishes writing only if the window holds
     * the whole body.
     */
    @Test
    @Timeout(60)
    fun `a response can arrive well ahead of the player reading it`() {
        val port = startServer(bodyBytes = 1536 * 1024)
        val client = TestIdentity.generate("client")
        PeerQuicClient.connect(
            host = "127.0.0.1",
            port = port,
            clientCertificate = client.certificate,
            clientKey = client.privateKey,
            expectedServerFingerprint = serverFingerprint,
        ).use { peer ->
            val response = peer.request("/segment/0")
            assertTrue(bodyWritten.await(20, TimeUnit.SECONDS), "the server stalled on the stream window")
            assertEquals(1536 * 1024, response.body.readBytes().size)
        }
    }

    @Test
    @Timeout(90)
    fun `aborting many partially read streams does not starve the connection`() {
        val port = startServer(bodyBytes = 1024 * 1024)
        val client = TestIdentity.generate("client")
        // The stock kwik connection window, i.e. exactly what leaked before the fix.
        PeerQuicClient.connect(
            host = "127.0.0.1",
            port = port,
            clientCertificate = client.certificate,
            clientKey = client.privateKey,
            expectedServerFingerprint = serverFingerprint,
            connectionWindowBytes = 2_621_440L,
        ).use { peer ->
            repeat(40) { index ->
                val response = peer.request("/segment/$index")
                assertEquals(200, response.header.status)
                // Read a little (so some bytes are consumed), let the server fill
                // the stream window (>= 250 KB in flight), then drop the rest like a seek does.
                assertEquals(1, response.body.read(ByteArray(1), 0, 1))
                Thread.sleep(100)
                response.body.close()
            }

            val started = System.nanoTime()
            val follow = peer.request("/tiny")
            assertEquals(16, follow.body.readBytes().size)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000
            assertTrue(elapsedMs < 5_000, "follow-up request took ${elapsedMs}ms; connection was starved")
        }
    }

    @Test
    @Timeout(120)
    fun `streams dropped immediately while the server still has bytes in flight are credited later`() {
        val port = startServer(bodyBytes = 1024 * 1024)
        val client = TestIdentity.generate("client")
        PeerQuicClient.connect(
            host = "127.0.0.1",
            port = port,
            clientCertificate = client.certificate,
            clientKey = client.privateKey,
            expectedServerFingerprint = serverFingerprint,
            connectionWindowBytes = 2_621_440L,
        ).use { peer ->
            // No pause: the close races the server, so most of each stream's
            // bytes are only "sent", never received — only the final size
            // (FIN / RESET_STREAM) reveals what to credit back.
            repeat(300) { index ->
                val response = peer.request("/segment/$index")
                assertEquals(1, response.body.read(ByteArray(1), 0, 1))
                response.body.close()
            }
            val follow = peer.request("/tiny")
            assertEquals(16, follow.body.readBytes().size)
        }
    }

    @Test
    @Timeout(60)
    fun `a closed stream whose final size arrives later is credited once the sweep sees it`() {
        val port = startServer(bodyBytes = 512 * 1024)
        val client = TestIdentity.generate("client")
        PeerQuicClient.connect(
            host = "127.0.0.1",
            port = port,
            clientCertificate = client.certificate,
            clientKey = client.privateKey,
            expectedServerFingerprint = serverFingerprint,
        ).use { peer ->
            val response = peer.request("/segment/0")
            response.body.read(ByteArray(8), 0, 8)
            response.body.close()
            // Whatever the server still had in flight is reconciled shortly after.
            val deadline = System.nanoTime() + 10_000_000_000L
            while (System.nanoTime() < deadline && peer.pendingFlowControlReclaims() > 0) Thread.sleep(50)
            assertEquals(0, peer.pendingFlowControlReclaims())
        }
    }
}
