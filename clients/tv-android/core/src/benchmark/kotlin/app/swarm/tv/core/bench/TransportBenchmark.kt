/**
 * Throughput benchmark for the TV transport (issue #642), shared by the JVM
 * harness (`./gradlew :core:throughputBench`) and the on-device one
 * (`scripts/tests/tv_throughput_bench.sh`). Both talk to the
 * `throughput_server` example of `swarm-p2p`, which uses the media server's
 * own QUIC settings.
 *
 * It measures the same bytes three ways so each layer's cost is visible:
 * plain TCP (the network), QUIC through [PeerQuicClient], and QUIC through
 * [PeerLoopbackProxy] over loopback HTTP, which is what the player sees.
 */
package app.swarm.tv.core.bench

import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.transport.PeerQuicClient
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URL
import java.security.PrivateKey
import java.security.cert.X509Certificate

/** Process-wide cost counters, read before and after each measurement. */
interface BenchmarkProbe {
    fun cpuMillis(): Long

    /** Bytes allocated on the managed heap so far. */
    fun allocatedBytes(): Long
}

class BenchmarkTarget(
    val host: String,
    val port: Int,
    val fingerprint: String,
    val certificate: X509Certificate,
    val privateKey: PrivateKey,
)

data class BenchmarkResult(
    val name: String,
    val bytes: Long,
    val millis: Long,
    val cpuMillis: Long,
    val allocatedBytes: Long,
) {
    val megabitsPerSecond: Double get() = bytes * 8.0 / 1000.0 / millis.coerceAtLeast(1)

    /** Heap bytes allocated per byte delivered. */
    val allocationRatio: Double get() = allocatedBytes.toDouble() / bytes.coerceAtLeast(1)

    override fun toString(): String = "%-22s %8.1f Mbps  %6d ms  %6d ms CPU  %6.2f B allocated per byte".format(
        name,
        megabitsPerSecond,
        millis,
        cpuMillis,
        allocationRatio,
    )
}

class TransportBenchmark(
    private val target: BenchmarkTarget,
    private val probe: BenchmarkProbe,
    /** Size of each response, about one HLS segment. */
    private val segmentBytes: Long = 2_500_000,
    private val segments: Int = 20,
) {
    private val totalBytes = segmentBytes * segments

    fun tcp(): BenchmarkResult = measure("tcp", totalBytes) {
        Socket().use { socket ->
            socket.connect(InetSocketAddress(target.host, target.port), 5_000)
            socket.soTimeout = 30_000
            socket.getOutputStream().write("$totalBytes\n".toByteArray())
            drain(socket.getInputStream())
        }
    }

    fun quic(): BenchmarkResult = connect().use { client ->
        measure("quic", totalBytes) {
            var received = 0L
            repeat(segments) {
                client.request("/bytes/$segmentBytes").body.use { received += drain(it) }
            }
            received
        }
    }

    fun quicThroughProxy(): BenchmarkResult = connect().use { client ->
        PeerLoopbackProxy.start().use { proxy ->
            proxy.register("bench", client)
            val url = URL(proxy.urlFor("bench", "/bytes/$segmentBytes"))
            measure("quic + loopback proxy", totalBytes) {
                var received = 0L
                repeat(segments) {
                    val connection = url.openConnection() as HttpURLConnection
                    connection.readTimeout = 30_000
                    received += connection.inputStream.use(::drain)
                }
                received
            }
        }
    }

    fun connect(): PeerQuicClient = PeerQuicClient.connect(
        host = target.host,
        port = target.port,
        clientCertificate = target.certificate,
        clientKey = target.privateKey,
        expectedServerFingerprint = target.fingerprint,
    )

    private fun measure(name: String, expected: Long, transfer: () -> Long): BenchmarkResult {
        val cpu = probe.cpuMillis()
        val allocated = probe.allocatedBytes()
        val started = System.nanoTime()
        val received = transfer()
        val millis = (System.nanoTime() - started) / 1_000_000
        val result = BenchmarkResult(
            name = name,
            bytes = received,
            millis = millis,
            cpuMillis = probe.cpuMillis() - cpu,
            allocatedBytes = probe.allocatedBytes() - allocated,
        )
        check(received == expected) { "$name delivered $received of $expected bytes" }
        return result
    }

    private fun drain(input: InputStream): Long {
        val buffer = ByteArray(64 * 1024)
        var total = 0L
        while (true) {
            val read = input.read(buffer)
            if (read < 0) return total
            total += read
        }
    }
}
