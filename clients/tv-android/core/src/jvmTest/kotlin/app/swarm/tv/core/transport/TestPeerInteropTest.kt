/**
 * The end-to-end check for a phone or TV talking to a real Rust peer: the
 * same QUIC endpoint and certificate allow-list the media server uses, run as
 * a separate process by `crates/swarm-p2p/examples/test_peer.rs`.
 *
 * Skips when that example hasn't been built, unless `SWARM_TEST_PEER` names
 * it, as CI does.
 */
package app.swarm.tv.core.transport

import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import java.io.File
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Request
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Assumptions.assumeTrue
import org.junit.jupiter.api.Test

class TestPeerInteropTest {
    private val device = TestIdentity.generate()
    private val proxy = PeerLoopbackProxy.start(secret = "0a1b2c")
    private val session = CatalogSession(proxy)
    private var peer: Process? = null

    @AfterEach
    fun tearDown() {
        session.close()
        proxy.close()
        peer?.destroy()
        peer?.waitFor(5, TimeUnit.SECONDS)
    }

    @Test
    fun `an approved device loads the catalog and reads a range of a movie through the proxy`() {
        val server = startPeer(allow = device.fingerprint)

        val library = runBlocking { session.refresh(listOf(server), device.certificate, device.privateKey) }

        assertEquals(emptyList<SwarmDevice>(), library.unreachable)
        val movie = library.entries.single()
        assertEquals("Test Pattern", movie.entry.title)
        val request = Request.Builder()
            .url(session.urlFor(server.deviceId, "/media/${movie.entry.entryKey}"))
            .header("Range", "bytes=150000-150999")
            .build()
        OkHttpClient().newCall(request).execute().use { response ->
            assertEquals(206, response.code)
            assertEquals("bytes 150000-150999/300000", response.header("Content-Range"))
            assertArrayEquals(
                ByteArray(1_000) { ((150_000 + it) % 251).toByte() },
                response.body!!.bytes(),
            )
        }
        assertNull(session.lastAttempt(server.deviceId))
    }

    @Test
    fun `a server that does not approve this device is reported as refusing it`() {
        val server = startPeer(allow = TestIdentity.generate().fingerprint)

        val library = runBlocking { session.refresh(listOf(server), device.certificate, device.privateKey) }

        assertEquals(listOf(server), library.unreachable)
        assertTrue(session.lastAttempt(server.deviceId)!!.refusedByServer)
    }

    private fun startPeer(allow: String): SwarmDevice {
        val named = System.getenv("SWARM_TEST_PEER")
        val binary = File(named ?: "../../../target/debug/examples/test_peer").canonicalFile
        if (named == null) {
            assumeTrue(binary.canExecute(), "test_peer not built: run `cargo build -p swarm-p2p --example test_peer`")
        }
        val process = ProcessBuilder(binary.path, "--allow", allow).redirectError(ProcessBuilder.Redirect.DISCARD).start()
        peer = process
        val ready = process.inputStream.bufferedReader().readLine().split(' ').associate {
            it.substringBefore('=') to it.substringAfter('=')
        }
        return SwarmDevice(
            deviceId = "test-peer",
            name = "Test peer",
            deviceType = DeviceType.SERVER,
            certFingerprint = ready.getValue("fingerprint"),
            online = true,
            metadata = mapOf("peer_addr" to ready.getValue("addr")),
        )
    }
}
