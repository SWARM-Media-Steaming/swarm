// Everything a SWARM client needs that isn't a screen: wire contracts, the
// catalog and watch rules, the STUN and peer clients, and the loopback proxy.
//
//   src/commonMain  platform-free Kotlin. Also compiled for iOS by
//                   clients/mobile, so no java.* or android.* here.
//   src/jvmMain     what needs java.*, OkHttp or kwik. The JVM build of this
//                   module is what both Android apps use.
//
// Two builds compile this module: this one (Fire TV) and clients/mobile, each
// with its own Kotlin version. No Android dependency, so it compiles and
// tests with just the JDK.
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.kotlin.multiplatform)
    alias(libs.plugins.kotlin.serialization)
}

kotlin {
    jvmToolchain(17)
    jvm {
        compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
    }

    // clients/mobile turns these on (see its gradle.properties). The Fire TV
    // build never needs an Apple toolchain.
    if (providers.gradleProperty("swarmIosTargets").orNull.toBoolean()) {
        iosArm64()
        iosSimulatorArm64()
    }

    sourceSets {
        commonMain.dependencies {
            implementation(libs.kotlinx.coroutines.core)
            implementation(libs.kotlinx.serialization.json)
        }
        jvmMain.dependencies {
            api(libs.okhttp) // StunApiClient's constructor exposes OkHttpClient to callers
            api(libs.kwik)    // PeerQuicClient's constructor exposes kwik types to callers
        }
        jvmTest {
            // The throughput benchmark is shared with :app's on-device
            // harness, so it lives outside both the shipped sources and
            // either test tree.
            kotlin.srcDir("src/benchmark/kotlin")
            dependencies {
                implementation(libs.junit.jupiter)
                implementation(libs.okhttp.mockwebserver)
                implementation(libs.kotlinx.coroutines.test)
                // Test-only: generates a self-signed X.509 identity for the interop
                // spike against the real Rust server. Production Android code uses
                // AndroidKeyStore instead (see AndroidDeviceIdentity) — this
                // never ships.
                implementation(libs.bouncycastle.pkix)
                implementation(libs.bouncycastle.prov)
            }
        }
    }
}

val jvmTestCompilation = kotlin.jvm().compilations.getByName("test")

tasks.named<Test>("jvmTest") {
    useJUnitPlatform()
    // Interop tests spawn a real OS subprocess (the Rust swarm-serverd
    // binary) and hold live QUIC/UDP resources — qualitatively different
    // from the fast, dependency-free unit tests here. Kept out of the
    // default suite; see the dedicated `interopTest` task below.
    filter {
        excludeTestsMatching("*InteropTest")
        excludeTestsMatching("*BenchmarkTest")
    }
}

// The names this module had as a plain JVM project. CI, the docs and
// `./gradlew test` use them.
tasks.register("test") {
    description = "Runs the unit tests."
    group = "verification"
    dependsOn("jvmTest")
}
tasks.register("compileKotlin") {
    description = "Compiles the module for the JVM."
    group = "build"
    dependsOn("compileKotlinJvm")
}

tasks.register<Test>("throughputBench") {
    description = "Measures TCP, QUIC and proxied QUIC throughput against the swarm-p2p throughput_server " +
        "example (cargo build --release -p swarm-p2p --example throughput_server)."
    group = "verification"
    useJUnitPlatform()
    testClassesDirs = jvmTestCompilation.output.classesDirs
    classpath = jvmTestCompilation.output.allOutputs + jvmTestCompilation.runtimeDependencyFiles
    filter {
        includeTestsMatching("*BenchmarkTest")
    }
    // As on Android (see interopTest below).
    enableAssertions = false
    testLogging { showStandardStreams = true }
    // SWARM_BENCH_JFR=<file> records CPU and allocation samples of the client.
    System.getenv("SWARM_BENCH_JFR")?.let { jvmArgs("-XX:StartFlightRecording=settings=profile,filename=$it") }
    outputs.upToDateWhen { false }
}

tasks.register<Test>("interopTest") {
    description = "Kwik <-> real Rust quinn server QUIC interop spike. Needs a release swarm-serverd build " +
        "(cargo build --release -p swarm-server --bin swarm-serverd) — skips gracefully if absent."
    group = "verification"
    useJUnitPlatform()
    testClassesDirs = jvmTestCompilation.output.classesDirs
    classpath = jvmTestCompilation.output.allOutputs + jvmTestCompilation.runtimeDependencyFiles
    filter {
        includeTestsMatching("*InteropTest")
    }
    // kwik's LossDetector.detectLostPackets() has `assert(lossDelay > 0)`
    // (core/recovery/LossDetector.java:159 as of kwik 0.10.3), which is
    // *reachable*: lossDelay is computed as
    // `(int) (9f/8f * max(smoothedRtt, latestRtt))` and both RTT estimates
    // are legitimately 0 microseconds early in a connection's life on a
    // loopback QUIC connection — trivially fast enough that this isn't the
    // rare edge case the assert's author evidently assumed. Root-caused
    // after finding this assert's exact source and confirming empirically:
    // running with assertions disabled here makes both the deterministic
    // 2-concurrent-connection crash AND the previously-mysterious
    // occasional single-connection "Connection closed" flakiness disappear
    // (6+ consecutive clean full-suite runs vs. near-certain failure with
    // assertions on) — one root cause explains both symptoms. This isn't
    // papering over a protocol bug: Java's `assert` is off by default on
    // every real JVM and on Android (ART doesn't enable it either), and
    // Gradle's Test task defaults `enableAssertions` to true — so the
    // *test harness*, not kwik or this project's code, was the thing
    // behaving unlike production. Disabling it here matches what a real
    // Android install actually does.
    enableAssertions = false
    // Each test method still gets a fresh JVM — cheap, and no longer load-
    // bearing for reliability the way it looked like it was before this
    // was root-caused, but no reason to remove it.
    forkEvery = 1
    maxParallelForks = 1
}
