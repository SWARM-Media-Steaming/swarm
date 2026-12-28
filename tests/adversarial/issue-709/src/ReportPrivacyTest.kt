package app.swarm.mobile.android

import app.swarm.mobile.AppModel
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.platform.Platform
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.app.data.ProblemReportDiagnostics
import kotlin.test.assertContains
import kotlin.test.assertEquals
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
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
}
