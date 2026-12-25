package app.swarm.mobile.android

import app.swarm.mobile.AppModel
import app.swarm.mobile.connect.AddRequest
import app.swarm.mobile.connect.AddState
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.platform.AndroidSwarmService
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.platform.SwarmService
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.app.data.ProblemReportDiagnostics
import kotlin.test.assertContains
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class ReportPrivacyTest {
    /** Issue #709: "The failure reason is included in problem reports, without IP addresses or tokens." */
    @Test
    fun `a problem report carries no address or token, however the log writes it`() {
        val leaks = listOf(
            Triple("IPv4 at the end of a sentence", "Failed to connect to 192.168.1.20.", "192.168.1.20"),
            // How java.net prints an address and port up to Android 13. The app supports Android 8.
            Triple("full IPv6 with a port", "Failed to connect to /2001:db8:12:34:a1b2:c3d4:e5f6:789:8543", "a1b2:c3d4:e5f6:789"),
            Triple("IPv6 before a colon", "2001:db8::7: Connection refused", "2001:db8::7"),
            Triple("token in JSON", """JSON input: {"code":"1","access_token":"tok-5ecret"}""", "tok-5ecret"),
        ).filter { (label, line, secret) ->
            val fake = FakePlatform()
            fake.nearby.value = listOf(STUDIO)
            fake.servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees"))
            val platform = object : Platform by fake {
                override val diagnostics = ProblemReportDiagnostics { "recent log\n$line" }
            }
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val model = AppModel(platform, scope, Dispatchers.Unconfined)
            model.saved.homeServers.value = listOf(STUDIO)
            model.refresh()
            model.reporter.byViewer(model.library.view.value.entries.single(), ProblemReportCategory.entries.first())
            val context = fake.servers.reports.single().context.orEmpty()
            scope.cancel()
            assertContains(context, "recent log", message = label)
            secret in context
        }.map { it.first }
        assertEquals(emptyList(), leaks)
    }

    /** Issue #709: "Never log tokens." */
    @Test
    fun `an answer from the service that cannot be read does not put its tokens in the log`() {
        val web = MockWebServer()
        web.enqueue(
            MockResponse().setBody(
                """{"activation_id":"a","code":"12345678","poll_token":"poll-5ecret","access_token":"tok-5ecret","expires_at":{}}""",
            ),
        )
        web.start()
        val logged = mutableListOf<String>()
        val platform = object : Platform by FakePlatform() {
            override val service: SwarmService = AndroidSwarmService(web.url("/").toString())
            override fun log(message: String, error: Throwable?) {
                logged += message + "\n" + error?.stackTraceToString().orEmpty()
            }
        }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default.limitedParallelism(1))
        try {
            val model = AppModel(platform, scope, Dispatchers.Default)
            model.addServer(AddRequest.Swarm)
            runBlocking { withTimeout(30_000) { model.adder.state.first { it is AddState.Failed } } }
        } finally {
            scope.cancel()
            web.shutdown()
        }
        assertTrue(logged.none { "5ecret" in it }, "logged a token: $logged")
    }
}
