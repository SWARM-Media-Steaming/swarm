/**
 * The transport benchmark on a real Fire TV (issue #642), driven by
 * `scripts/tests/tv_throughput_bench.sh`. It is skipped in every other
 * instrumentation run: without a `swarmBench` argument there is nothing to do.
 *
 * `swarmBench=identity` reports the TV's certificate fingerprint so the server
 * can allow it; `swarmBench=run` measures against `swarmBenchServer`
 * (`host:port`), pinned to `swarmBenchFingerprint`.
 */
package app.swarm.tv.app.bench

import android.os.Bundle
import android.os.Debug
import android.os.Process
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import app.swarm.tv.app.data.AndroidDeviceIdentity
import app.swarm.tv.core.bench.BenchmarkProbe
import app.swarm.tv.core.bench.BenchmarkResult
import app.swarm.tv.core.bench.BenchmarkTarget
import app.swarm.tv.core.bench.TransportBenchmark
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ThroughputBenchmarkInstrumentedTest {
    private val arguments = InstrumentationRegistry.getArguments()

    private object DeviceProbe : BenchmarkProbe {
        override fun cpuMillis(): Long = Process.getElapsedCpuTime()

        override fun allocatedBytes(): Long = runtimeStat("art.gc.bytes-allocated")
    }

    @Test
    fun measureThroughput() {
        val mode = arguments.getString("swarmBench")
        assumeTrue("not a benchmark run", mode != null)
        val fingerprint = AndroidDeviceIdentity.ensureFingerprint()
        if (mode == "identity") {
            report("swarmBenchIdentity=$fingerprint")
            return
        }
        val server = requireNotNull(arguments.getString("swarmBenchServer")) { "swarmBenchServer=host:port" }
        val benchmark = TransportBenchmark(
            BenchmarkTarget(
                host = server.substringBeforeLast(':'),
                port = server.substringAfterLast(':').toInt(),
                fingerprint = requireNotNull(arguments.getString("swarmBenchFingerprint")) { "swarmBenchFingerprint" },
                certificate = AndroidDeviceIdentity.certificate(),
                privateKey = AndroidDeviceIdentity.privateKey(),
            ),
            DeviceProbe,
            segments = arguments.getString("swarmBenchSegments")?.toInt() ?: 40,
        )
        measure(benchmark::tcp)
        measure(benchmark::quic)
        measure(benchmark::quicThroughProxy)
    }

    private fun measure(run: () -> BenchmarkResult) {
        val collections = runtimeStat("art.gc.gc-count")
        val collectionMillis = runtimeStat("art.gc.gc-time")
        val result = run()
        report(
            "$result  ${runtimeStat("art.gc.gc-count") - collections} GCs " +
                "(${runtimeStat("art.gc.gc-time") - collectionMillis} ms)",
        )
    }

    private fun report(line: String) {
        InstrumentationRegistry.getInstrumentation()
            .sendStatus(0, Bundle().apply { putString("stream", "$line\n") })
    }
}

private fun runtimeStat(name: String): Long = Debug.getRuntimeStat(name)?.toLongOrNull() ?: 0L
