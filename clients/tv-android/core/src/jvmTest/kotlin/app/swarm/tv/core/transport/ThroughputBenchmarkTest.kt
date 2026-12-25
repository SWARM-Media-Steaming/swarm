/**
 * The transport benchmark on the JVM (issue #642). Not part of `:core:test`:
 *
 * ```sh
 * cargo build --release -p swarm-p2p --example throughput_server
 * cd clients/tv-android && ./gradlew :core:throughputBench --rerun
 * ```
 *
 * `SWARM_BENCH_DELAY_MS` adds that round-trip time to QUIC (not to the TCP
 * baseline), which shows the receive-window limit that a slow link hits.
 * `SWARM_BENCH_SEGMENTS` changes the number of 2.5 MB responses (default 20).
 */
package app.swarm.tv.core.transport

import app.swarm.tv.core.bench.BenchmarkProbe
import app.swarm.tv.core.bench.BenchmarkTarget
import app.swarm.tv.core.bench.TransportBenchmark
import java.io.File
import java.lang.management.ManagementFactory
import kotlin.concurrent.thread
import org.junit.jupiter.api.Assumptions.assumeTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.Timeout

class ThroughputBenchmarkTest {
    private object JvmProbe : BenchmarkProbe {
        private val threads = ManagementFactory.getThreadMXBean() as com.sun.management.ThreadMXBean
        private val os = ManagementFactory.getOperatingSystemMXBean() as com.sun.management.OperatingSystemMXBean

        override fun cpuMillis(): Long = os.processCpuTime / 1_000_000

        // Never decreases: a thread that exits keeps its last reading, so a
        // connection torn down mid-measurement cannot make the total negative.
        private val byThread = HashMap<Long, Long>()

        override fun allocatedBytes(): Long {
            val ids = threads.allThreadIds
            val allocated = threads.getThreadAllocatedBytes(ids)
            ids.indices.forEach { if (allocated[it] > 0) byThread[ids[it]] = allocated[it] }
            return byThread.values.sum()
        }
    }

    @Test
    @Timeout(600)
    fun `measure tcp, quic and proxied quic throughput`() {
        val binary = File("../../../target/release/examples/throughput_server").canonicalFile
        assumeTrue(binary.exists(), "build the throughput_server example first")
        val identity = TestIdentity.generate("bench-client")
        val delayMs = System.getenv("SWARM_BENCH_DELAY_MS")?.toLong() ?: 0L
        val segments = System.getenv("SWARM_BENCH_SEGMENTS")?.toInt() ?: 20

        val server = ProcessBuilder(
            binary.path, "--allow", identity.fingerprint, "--delay-ms", delayMs.toString(),
        ).redirectError(ProcessBuilder.Redirect.INHERIT).start()
        try {
            val ready = server.inputStream.bufferedReader().readLine()
            val match = checkNotNull(Regex("addr=(\\S+):(\\d+) fingerprint=([0-9a-f]{64})").find(ready.orEmpty())) {
                "server did not start: $ready"
            }
            val (host, port, fingerprint) = match.destructured
            thread(isDaemon = true) { server.inputStream.copyTo(System.out) }
            val benchmark = TransportBenchmark(
                BenchmarkTarget(host, port.toInt(), fingerprint, identity.certificate, identity.privateKey),
                JvmProbe,
                segments = segments,
            )
            println("round-trip delay added to QUIC: $delayMs ms")
            println(benchmark.tcp())
            println(benchmark.quic())
            println(benchmark.quicThroughProxy())
        } finally {
            server.destroy()
        }
    }
}
