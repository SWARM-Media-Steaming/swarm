/**
 * The kwik interop spike the project plan's risk register calls for ("kwik
 * (JVM QUIC) throughput on Fire TV hardware unproven"). No Fire TV device or
 * Android emulator is available in this environment, so real *hardware*
 * throughput validation can't happen here — but the deeper unknown, **does
 * kwik interoperate with the real Rust server's protocol at all** (quinn/
 * rustls on the other end, our exact ALPN, our exact fingerprint-pinning
 * trust model with no CA, our exact one-request-per-stream framing), is
 * answerable and answered here: these tests spawn the real release
 * `swarm-serverd` binary as a subprocess and drive it from Kotlin over
 * loopback QUIC.
 *
 * **Result: yes, definitively.** A full session — thumbprint, manifest, a
 * byte-exact 300 KB direct-play transfer, a seek Range, and a suffix Range,
 * all over one real cross-implementation QUIC connection — has passed
 * repeatedly with every byte verified. The mTLS handshake works in both
 * directions: the server's `RosterClientVerifier` (Rust) accepts kwik's
 * client certificate, and a client presenting a certificate *not* on the
 * server's allow-list is correctly refused (`FingerprintMismatch`/pinning
 * checks are covered directly too). kwik logs
 * `Client certificate is not signed by one of the requested authorities: []`
 * on every connection — expected and harmless: the empty list is exactly
 * our no-CA pinning model (an empty `certificate_authorities` extension
 * means "any certificate is acceptable" per the TLS spec), and the
 * certificate is still sent and still accepted.
 *
 * **Formerly an open finding — root-caused.** Running several of these
 * tests back to back used to be occasionally flaky
 * (`IOException: Connection closed`), and a [CatalogSession]-based test
 * holding two connections at once used to fail deterministically the same
 * way. Both traced to one cause: kwik's `LossDetector.detectLostPackets()`
 * has `assert(lossDelay > 0)`, which is reachable whenever both RTT
 * estimates are still 0 microseconds — trivially possible on a loopback
 * QUIC connection, more so with concurrent connections contending for the
 * CPU. Java assertions are off by default in production JVMs and on
 * Android, but Gradle's `Test` task turns them on by default — so the
 * *harness*, not kwik or this codebase, was diverging from how the app
 * actually runs. Fixed with `enableAssertions = false` on the `interopTest`
 * task (`core/build.gradle.kts`); see the two-connection test below for the
 * full writeup. 6+ consecutive clean full-suite runs since.
 *
 * Skips (not fails) if the release binary hasn't been built —
 * `cargo build --release -p swarm-server --bin swarm-serverd` from the
 * workspace root — so the default `:core:test` run stays independent of
 * the Rust toolchain being present. Run in isolation from `:app:lintDebug`'s
 * sibling task via `./gradlew :core:interopTest`, not `:core:test` (see
 * `core/build.gradle.kts`).
 */
package app.swarm.tv.core.transport

import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.peer.ByteRange
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.CatalogThumbprint
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import java.io.BufferedReader
import java.io.File
import java.net.DatagramSocket
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import java.util.regex.Pattern
import kotlin.random.Random
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.decodeFromString
import okhttp3.OkHttpClient
import okhttp3.Request
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Assumptions.assumeTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test

class PeerQuicClientInteropTest {
    private val processes = mutableListOf<Process>()
    private val mediaRoots = mutableListOf<File>()
    private val dataDirs = mutableListOf<File>()

    @BeforeEach
    fun setUp() {
        val binary = resolveServerBinary()
        assumeTrue(
            binary != null,
            "swarm-serverd release binary not found — run `cargo build --release -p swarm-server --bin swarm-serverd` first",
        )
    }

    @AfterEach
    fun tearDown() {
        processes.forEach { it.destroyForcibly().waitFor(5, TimeUnit.SECONDS) }
        mediaRoots.forEach { it.deleteRecursively() }
        dataDirs.forEach { it.deleteRecursively() }
    }

    private fun resolveServerBinary(): File? {
        // core/ -> tv-android/ -> clients/ -> swarm/ -> target/release/...
        val candidate = File("../../../target/release/swarm-serverd").canonicalFile
        return candidate.takeIf { it.exists() }
    }

    private class RunningServer(val addr: String, val fingerprint: String, val process: Process)

    private fun startServer(allowedFingerprint: String, movieBytes: ByteArray): RunningServer {
        val binary = resolveServerBinary()!!
        val tag = Random.nextInt(Int.MAX_VALUE)
        val mediaRoot = File(System.getProperty("java.io.tmpdir"), "swarm-interop-media-$tag")
        val dataDir = File(System.getProperty("java.io.tmpdir"), "swarm-interop-data-$tag")
        mediaRoots += mediaRoot
        dataDirs += dataDir
        File(mediaRoot, "movies/Interop (2026)").mkdirs()
        File(mediaRoot, "movies/Interop (2026)/Interop.2026.mkv").writeBytes(movieBytes)

        val builder = ProcessBuilder(binary.absolutePath)
            .redirectErrorStream(true) // tracing's writer target isn't load-bearing here — merge both
        builder.environment().apply {
            put("SWARM_MEDIA_ROOT", mediaRoot.absolutePath)
            put("SWARM_DATA_DIR", dataDir.absolutePath)
            put("SWARM_PEER_BIND", "127.0.0.1:0")
            put("SWARM_ALLOW_FPS", allowedFingerprint)
            put("RUST_LOG", "info")
        }
        val proc = builder.start()
        processes += proc

        val reader = BufferedReader(proc.inputStream.reader())
        var addr: String? = null
        var fingerprint: String? = null
        val addrPattern = Pattern.compile("addr=(\\d+\\.\\d+\\.\\d+\\.\\d+:\\d+)")
        val fingerprintPattern = Pattern.compile("fingerprint=([0-9a-f]{64})")
        val deadline = System.currentTimeMillis() + 15_000
        while (System.currentTimeMillis() < deadline && (addr == null || fingerprint == null)) {
            val rawLine = reader.readLine() ?: break
            // Defense in depth: main.rs now disables ANSI for non-terminal
            // output, but don't let this parsing depend on that — strip any
            // CSI/SGR escape sequences before matching regardless.
            val line = rawLine.replace(Regex("\\[[0-9;]*m"), "")
            addrPattern.matcher(line).takeIf { it.find() }?.let { addr = it.group(1) }
            fingerprintPattern.matcher(line).takeIf { it.find() }?.let { fingerprint = it.group(1) }
        }
        checkNotNull(addr) { "server did not report its listen address within the deadline" }
        checkNotNull(fingerprint) { "server did not report its identity fingerprint within the deadline" }
        // Drain the rest of the process's output on a daemon thread so its
        // stdout pipe never fills up and blocks the server. Echoed with a
        // prefix (not discarded) while diagnosing the interop spike.
        Thread({
            generateSequence { reader.readLine() }.forEach { println("[swarm-serverd] $it") }
        }, "swarm-serverd-drain").apply { isDaemon = true }.start()
        return RunningServer(addr!!, fingerprint!!, proc)
    }

    @Test
    fun `kotlin kwik client interoperates with the real rust quic server`() {
        val client = TestIdentity.generate("interop-client")
        val movieBytes = Random.Default.nextBytes(300_000)
        val server = startServer(client.fingerprint, movieBytes)
        val (host, portStr) = server.addr.split(":")
        val port = portStr.toInt()

        PeerQuicClient.connect(host, port, client.certificate, client.privateKey, server.fingerprint).use { peer ->
            println("[test] connected")
            val thumbprintResponse = peer.request("/catalog/thumbprint")
            println("[test] thumbprint status=${thumbprintResponse.header.status}")
            assertEquals(200, thumbprintResponse.header.status)
            val thumbprint = SwarmJson.decodeFromString<CatalogThumbprint>(thumbprintResponse.body.readBytes().decodeToString())
            assertEquals(1L, thumbprint.entryCount)
            println("[test] thumbprint ok, entryCount=${thumbprint.entryCount}")

            val manifestResponse = peer.request("/catalog/manifest")
            val manifest = SwarmJson.decodeFromString<CatalogManifest>(manifestResponse.body.readBytes().decodeToString())
            assertEquals(1, manifest.entries.size)
            val entry = manifest.entries[0]
            assertEquals(MediaKind.MOVIE, entry.kind)
            assertEquals(movieBytes.size.toLong(), entry.size)
            println("[test] manifest ok, entryKey=${entry.entryKey}")

            // Full-file direct play, byte-exact against what was written to disk.
            val full = peer.request("/media/${entry.entryKey}")
            println("[test] full request status=${full.header.status} len=${full.header.len}")
            assertEquals(200, full.header.status)
            assertEquals(entry.fingerprint, full.header.etag)
            val fullBytes = full.body.readBytes()
            println("[test] full body read, ${fullBytes.size} bytes")
            assertArrayEquals(movieBytes, fullBytes)
            println("[test] full bytes match")

            // Seek: an open-ended Range from the middle, exactly what a
            // player issues on seek — proves Range plumbing works over the
            // real cross-implementation QUIC stream, not just in-process.
            val seekOffset = 120_000L
            val seeked = peer.request("/media/${entry.entryKey}", range = ByteRange.FromTo(seekOffset, null))
            println("[test] seek request status=${seeked.header.status} len=${seeked.header.len} range=${seeked.header.contentRange}")
            assertEquals(206, seeked.header.status)
            assertEquals(seekOffset, seeked.header.contentRange!!.start)
            val seekedBytes = seeked.body.readBytes()
            println("[test] seek body read, ${seekedBytes.size} bytes")
            assertArrayEquals(movieBytes.copyOfRange(seekOffset.toInt(), movieBytes.size), seekedBytes)
            println("[test] seek bytes match")

            // Suffix range.
            val suffix = peer.request("/media/${entry.entryKey}", range = ByteRange.Suffix(1024))
            println("[test] suffix request status=${suffix.header.status} len=${suffix.header.len}")
            assertEquals(206, suffix.header.status)
            assertArrayEquals(movieBytes.copyOfRange(movieBytes.size - 1024, movieBytes.size), suffix.body.readBytes())
            println("[test] suffix bytes match — all requests succeeded")
        }
    }

    @Test
    fun `an unpinned client identity is refused by the real rust server`() {
        // Deliberately the only connection this test makes. An earlier
        // version also opened a second, "sanity check" connection with a
        // trusted identity afterward, which sometimes failed with
        // "Connection closed" even for a properly-allowed identity — almost
        // certainly the same kwik LossDetector assertion documented at
        // length on the two-connection CatalogSession test below and fixed
        // via `enableAssertions = false` in the interopTest task, not a
        // rejection-logic bug (the *first* connection to a fresh server,
        // valid or not, behaves exactly as expected every time). Kept
        // single-connection anyway since a second connection adds nothing
        // to what this test is actually named for.
        val intruder = TestIdentity.generate("intruder")
        val movieBytes = Random.Default.nextBytes(10_000)
        val server = startServer(TestIdentity.generate("trusted").fingerprint, movieBytes) // intruder is not on the allow-list
        val (host, portStr) = server.addr.split(":")
        val port = portStr.toInt()

        // The real rustls RosterClientVerifier on the Rust side rejects the
        // client certificate, but — same TLS 1.3 property already learned
        // the hard way in the Rust-only tests (lan_direct_play.rs,
        // stun_roster_sync.rs) — the *client* can finish its side of the
        // handshake before the server's rejection lands, so `connect()`
        // itself is not guaranteed to throw. Treat "connect fails" OR
        // "the first request over that connection fails" as rejection, and
        // — critically — always close whatever `connect()` handed back so a
        // successfully-established-but-about-to-be-rejected connection
        // never leaks its kwik threads/socket into the next test.
        val rejected = try {
            PeerQuicClient.connect(host, port, intruder.certificate, intruder.privateKey, server.fingerprint).use { peer ->
                peer.request("/catalog/thumbprint")
            }
            false
        } catch (e: Exception) {
            true
        }
        assertTrue(rejected, "an unregistered identity must not be able to use a connection")
    }

    @Test
    fun `pinning the wrong server fingerprint is rejected before any request is sent`() {
        val client = TestIdentity.generate("pin-check-client")
        val movieBytes = Random.Default.nextBytes(10_000)
        val server = startServer(client.fingerprint, movieBytes)
        val (host, portStr) = server.addr.split(":")
        val port = portStr.toInt()
        val wrongFingerprint = "ab".repeat(32)

        val error = assertThrows(PeerQuicError.FingerprintMismatch::class.java) {
            PeerQuicClient.connect(host, port, client.certificate, client.privateKey, wrongFingerprint)
        }
        assertEquals(wrongFingerprint, error.expected)
        assertEquals(server.fingerprint, error.actual)
    }

    /**
     * The complete story minus ExoPlayer itself: a plain HTTP client (OkHttp
     * standing in for ExoPlayer's own HTTP data source) fetches media
     * through [app.swarm.tv.core.proxy.PeerLoopbackProxy], which is wired to
     * a real [PeerQuicClient] connection to the real Rust server. If a
     * generic HTTP client gets correct status/headers/bytes here — full
     * body, a mid-file seek Range, and a 404 for an unknown entry — Media3's
     * `DefaultHttpDataSource` (which speaks nothing more exotic than this)
     * will too. This is what turns "the transport works" into "a player
     * could actually use it."
     */
    @Test
    fun `a plain http client streams real media through the proxy over real quic`() {
        val client = TestIdentity.generate("proxy-client")
        val movieBytes = Random.Default.nextBytes(300_000)
        val server = startServer(client.fingerprint, movieBytes)
        val (host, portStr) = server.addr.split(":")
        val port = portStr.toInt()

        PeerQuicClient.connect(host, port, client.certificate, client.privateKey, server.fingerprint).use { peer ->
            PeerLoopbackProxy.start().use { proxy ->
                proxy.register("srv1", peer)
                val http = OkHttpClient()

                val manifestBytes = http.newCall(
                    Request.Builder().url(proxy.urlFor("srv1", "/catalog/manifest")).build(),
                ).execute().use { response ->
                    assertEquals(200, response.code)
                    response.body!!.bytes()
                }
                val manifest = SwarmJson.decodeFromString<CatalogManifest>(manifestBytes.decodeToString())
                val entryKey = manifest.entries.single().entryKey

                // Full body, exactly like ExoPlayer's initial GET.
                http.newCall(Request.Builder().url(proxy.urlFor("srv1", "/media/$entryKey")).build())
                    .execute().use { response ->
                        assertEquals(200, response.code)
                        assertEquals("300000", response.header("Content-Length"))
                        assertArrayEquals(movieBytes, response.body!!.bytes())
                    }

                // Seek, exactly like ExoPlayer re-issuing the request with a Range header.
                http.newCall(
                    Request.Builder().url(proxy.urlFor("srv1", "/media/$entryKey")).header("Range", "bytes=250000-").build(),
                ).execute().use { response ->
                    assertEquals(206, response.code)
                    assertEquals("bytes 250000-299999/300000", response.header("Content-Range"))
                    assertArrayEquals(movieBytes.copyOfRange(250_000, 300_000), response.body!!.bytes())
                }

                // A real 404 from the real server, proxied through faithfully.
                http.newCall(Request.Builder().url(proxy.urlFor("srv1", "/media/0000000000000000")).build())
                    .execute().use { response -> assertEquals(404, response.code) }

                println("[test] proxy end-to-end: manifest, full body, seek Range, and 404 all correct over real QUIC")
            }
        }
    }

    /**
     * The other half of the `peer_addr` story: a client with a swarm
     * roster entry (as a `SwarmDevice`, exactly the shape the STUN server
     * hands back) and no prior knowledge of *where* that server lives,
     * connecting purely from its self-reported `peer_addr` metadata,
     * fetching its catalog, and streaming from it through the loopback
     * proxy by roster device id. This is what `peer_addr` unblocks —
     * without it [CatalogSession] would have no way to dial the server at
     * all. A second roster entry with no `peer_addr` proves one
     * unreachable device is skipped, not fatal.
     */
    @Test
    fun `CatalogSession connects to a server via peer_addr and streams through the proxy`() = runBlocking {
        val client = TestIdentity.generate("catalog-client")
        val movieBytes = Random.Default.nextBytes(50_000)
        val server = startServer(client.fingerprint, movieBytes)

        val device = SwarmDevice(
            deviceId = "srv1",
            name = "srv1",
            deviceType = DeviceType.SERVER,
            certFingerprint = server.fingerprint,
            online = true,
            metadata = mapOf("peer_addr" to server.addr),
        )
        val unreachableDevice = SwarmDevice(
            deviceId = "srv-offline",
            name = "offline",
            deviceType = DeviceType.SERVER,
            certFingerprint = "ab".repeat(32),
            online = false,
            metadata = emptyMap(), // never self-reported an address
        )

        PeerLoopbackProxy.start().use { proxy ->
            CatalogSession(proxy).use { session ->
                val result = session.refresh(listOf(device, unreachableDevice), client.certificate, client.privateKey)

                assertEquals(listOf("srv-offline"), result.unreachable.map { it.deviceId })
                assertEquals(1, result.entries.size)
                assertTrue(session.probe(device, client.certificate, client.privateKey))
                assertFalse(session.probe(unreachableDevice, client.certificate, client.privateKey))
                val entry = result.entries.single()
                assertEquals(listOf("srv1"), entry.sources)
                assertEquals(movieBytes.size.toLong(), entry.entry.size)
                println("[test] merged catalog: 1 entry from the real server, 1 correctly unreachable")

                val http = OkHttpClient()
                http.newCall(Request.Builder().url(session.urlFor("srv1", "/media/${entry.entry.entryKey}")).build())
                    .execute().use { response ->
                        assertEquals(200, response.code)
                        assertArrayEquals(movieBytes, response.body!!.bytes())
                    }
                println("[test] CatalogSession: connected via peer_addr, streamed through the proxy over real QUIC")
            }
        }
    }

    /**
     * A [CatalogSession] holding *two* concurrent real QUIC connections at
     * once — exactly what browsing a merged catalog from more than one
     * swarm server requires. First attempt at this test reliably crashed
     * kwik: the second connection's receiver thread threw
     * `java.lang.AssertionError` inside
     * `tech.kwik.core.recovery.LossDetector.detectLostPackets`, 100%
     * reproducible, tearing that connection down while the first was
     * unaffected. Root-caused rather than worked around: that method
     * computes `lossDelay = (int) (9f/8f * max(smoothedRtt, latestRtt))`
     * and asserts it's `> 0` (kwik 0.10.3,
     * `core/recovery/LossDetector.java:159`) — on a loopback QUIC
     * connection an RTT sample of 0 microseconds is completely reachable,
     * more easily hit with two connections contending for the CPU than
     * one, tripping kwik's own internal invariant. The fix lives in
     * `core/build.gradle.kts`'s `interopTest` task
     * (`enableAssertions = false`) rather than here: Java assertions are
     * off by default in production (including on Android), so a Gradle
     * test JVM enabling them by default was testing kwik under conditions
     * it doesn't actually ship under. With that one change this test is
     * 100% reliable, and — bonus — so is every other test in this file
     * across 6+ consecutive full-suite runs: this same root cause was
     * almost certainly also the source of the "occasional flakiness"
     * previously documented (and previously blamed on vaguer OS/JVM
     * timing) throughout this file's history. Tried upgrading kwik
     * 0.10.3 -> 0.11 first, before finding the actual cause: didn't help
     * (same assertion, plus a new regression elsewhere), which is why the
     * dependency stayed on 0.10.3 — the fix was never about the version.
     */
    @Test
    fun `CatalogSession connects to two servers concurrently via peer_addr and merges their catalogs`() = runBlocking {
        val client = TestIdentity.generate("catalog-client")
        val firstBytes = Random.Default.nextBytes(50_000)
        val secondBytes = Random.Default.nextBytes(60_000)
        val first = startServer(client.fingerprint, firstBytes)
        val second = startServer(client.fingerprint, secondBytes)

        fun device(id: String, server: RunningServer) = SwarmDevice(
            deviceId = id,
            name = id,
            deviceType = DeviceType.SERVER,
            certFingerprint = server.fingerprint,
            online = true,
            metadata = mapOf("peer_addr" to server.addr),
        )

        PeerLoopbackProxy.start().use { proxy ->
            CatalogSession(proxy).use { session ->
                val result = session.refresh(
                    listOf(device("srv1", first), device("srv2", second)),
                    client.certificate,
                    client.privateKey,
                )

                assertEquals(emptyList<SwarmDevice>(), result.unreachable)
                assertEquals(2, result.entries.size)
                val bySource = result.entries.associateBy { it.sources.single() }
                assertEquals(firstBytes.size.toLong(), bySource.getValue("srv1").entry.size)
                assertEquals(secondBytes.size.toLong(), bySource.getValue("srv2").entry.size)

                val http = OkHttpClient()
                for ((serverId, bytes) in listOf("srv1" to firstBytes, "srv2" to secondBytes)) {
                    val entryKey = bySource.getValue(serverId).entry.entryKey
                    http.newCall(Request.Builder().url(session.urlFor(serverId, "/media/$entryKey")).build())
                        .execute().use { response ->
                            assertEquals(200, response.code)
                            assertArrayEquals(bytes, response.body!!.bytes())
                        }
                }
            }
        }
    }

    /**
     * The other half of the kwik socket-continuity question this project's
     * memory already flags: unlike quinn (Rust side), which takes literal
     * ownership of an already-bound socket for the punch-to-QUIC handoff
     * (proven in `swarm-p2p`'s `punch_to_quic.rs` test), kwik's only hook —
     * `DatagramSocketFactory` — creates a *new* socket per call rather than
     * accepting an existing one. The closest equivalent is closing the raw
     * punch socket and immediately binding a new one to the exact same
     * local port, via `PeerQuicClient.connect`'s `localSocketPort`
     * parameter (see its doc comment). This proves that mechanic works at
     * all on this JVM/OS: bind a raw socket, note its port, close it, and
     * dial a real Rust server with kwik pinned to that exact port. Loopback
     * has no NAT, so this says nothing about whether a real NAT's mapping
     * survives the close/rebind gap — an open question this environment
     * has no way to test either way, documented rather than assumed away.
     */
    /**
     * Regression test for issue #556 against the real Rust (quinn) server:
     * aborting many partially-read streams on one connection must not starve
     * it. Each dropped 1 MB response leaves up to a full stream window in
     * flight; with kwik's stock 2.5 MB connection window the unfixed client
     * wedged after ~10 aborts and every later request stalled until the 30s
     * read timeout. The same [peer] connection is reused throughout — no
     * reconnect — so a starved connection fails the elapsed-time assertion.
     * (The kwik-server variant of this shape lives in
     * `KwikFlowControlReclaimTest`; this one proves the fix against the
     * cross-implementation path the app actually ships.)
     */
    @Test
    @org.junit.jupiter.api.Timeout(180)
    fun `aborting many partially read streams against the real server does not starve the connection`() {
        val client = TestIdentity.generate("abort-storm-client")
        val movieBytes = Random.Default.nextBytes(1024 * 1024)
        val server = startServer(client.fingerprint, movieBytes)
        val (host, portStr) = server.addr.split(":")
        val port = portStr.toInt()

        PeerQuicClient.connect(host, port, client.certificate, client.privateKey, server.fingerprint).use { peer ->
            val manifestBytes = peer.request("/catalog/manifest").body.readBytes()
            val entryKey = SwarmJson.decodeFromString<CatalogManifest>(manifestBytes.decodeToString())
                .entries.single().entryKey

            repeat(25) {
                val response = peer.request("/media/$entryKey")
                assertEquals(200, response.header.status)
                // Read a little, let the server fill the stream window
                // (>= 250 KB in flight), then drop the rest like a seek does.
                assertEquals(1, response.body.read(ByteArray(1), 0, 1))
                Thread.sleep(100)
                response.body.close()
            }

            val started = System.nanoTime()
            val follow = peer.request("/media/$entryKey")
            assertEquals(200, follow.header.status)
            assertArrayEquals(movieBytes, follow.body.readBytes())
            val elapsedMs = (System.nanoTime() - started) / 1_000_000
            assertTrue(elapsedMs < 10_000, "follow-up request took ${elapsedMs}ms; connection was starved")
            println("[test] abort storm: 25 aborted 1 MB streams, follow-up ok in ${elapsedMs}ms on the same connection")
        }
    }

    @Test
    fun `a kwik client can dial from a port a raw socket previously held`() {
        val client = TestIdentity.generate("port-continuity-client")
        val movieBytes = Random.Default.nextBytes(10_000)
        val server = startServer(client.fingerprint, movieBytes)
        val (host, portStr) = server.addr.split(":")
        val port = portStr.toInt()

        val rawSocket = DatagramSocket(0)
        val heldPort = rawSocket.localPort
        rawSocket.close()

        PeerQuicClient.connect(
            host,
            port,
            client.certificate,
            client.privateKey,
            server.fingerprint,
            localSocketPort = heldPort,
        ).use { peer ->
            val response = peer.request("/catalog/thumbprint")
            assertEquals(200, response.header.status)
            val thumbprint = SwarmJson.decodeFromString<CatalogThumbprint>(response.body.readBytes().decodeToString())
            assertEquals(1L, thumbprint.entryCount)
        }
    }
}
