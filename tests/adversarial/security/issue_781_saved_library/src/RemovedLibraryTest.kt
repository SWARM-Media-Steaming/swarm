package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.AndroidCatalogCache
import app.swarm.tv.app.data.AndroidClientNotificationStore
import app.swarm.tv.app.data.AndroidConnectionStore
import app.swarm.tv.app.data.AndroidDisconnectedServerStore
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.AndroidLanConnectionStore
import app.swarm.tv.app.data.AndroidLikedEntriesStore
import app.swarm.tv.app.data.AndroidWatchStateStore
import app.swarm.tv.app.data.AndroidWatchlistStore
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.data.db.AppDatabase
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.peer.ByteRange
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.CatalogThumbprint
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PeerResponseHeader
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.PlaybackPlan
import app.swarm.tv.core.peer.PlaybackPreferences
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.ActivationStatus
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.rest.SwarmSummary
import app.swarm.tv.core.token.InMemoryTokenStore
import app.swarm.tv.core.transport.PeerConnection
import app.swarm.tv.core.transport.PeerResponse
import java.io.ByteArrayInputStream
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #781, security: "If the service says this TV was removed, or its demo
 * membership ended, leave the saved library and do what happens today." The
 * library is now open before the service answers, so the viewer can be on
 * another screen when it does. Same set-up as the repository's
 * SavedLibraryStartupTest: the real view model and stores, with only the SWARM
 * service and the media server's wire faked.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class RemovedLibraryTest {
    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val proxy = PeerLoopbackProxy.start()
    private val device = SwarmDevice(
        "server", "Den", DeviceType.SERVER, "cd".repeat(32), online = true,
        metadata = mapOf("peer_addr" to "192.168.1.2:8544"),
    )
    private val library = CatalogManifest(
        "v1",
        listOf(
            CatalogEntry("a", "fp-a", MediaKind.MOVIE, "Alpha", size = 1),
            CatalogEntry("s", "fp-s", MediaKind.TRACK, "Song", size = 1),
        ),
    )

    /** Closed until the service answers for this TV's server list. */
    @Volatile private var serviceGate = CountDownLatch(1)
    @Volatile private var serviceStatus = 403

    private val service = MockWebServer().apply {
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.path.orEmpty()
                return when {
                    path.endsWith("/devices") -> {
                        serviceGate.await(30, TimeUnit.SECONDS)
                        val code = if (serviceStatus == 403) "forbidden" else "unauthorized"
                        MockResponse().setResponseCode(serviceStatus).setBody("""{"code":"$code","message":"gone"}""")
                    }
                    path == "/api/v1/activations" -> MockResponse().setBody(
                        SwarmJson.encodeToString(
                            CreateActivationResponse.serializer(),
                            CreateActivationResponse("id", "ABCD", "poll", "new-token", "2099-01-01T00:00:00Z"),
                        ),
                    )
                    path.startsWith("/api/v1/activations/") -> MockResponse().setBody(
                        SwarmJson.encodeToString(
                            ActivationStatusResponse.serializer(),
                            ActivationStatusResponse(ActivationStatus.PENDING, expiresAt = "2099-01-01T00:00:00Z"),
                        ),
                    )
                    else -> MockResponse().setResponseCode(404)
                }
            }
        }
        start()
    }

    private val mediaServer = object : PeerConnection {
        override fun request(
            path: String, range: ByteRange?, ifNoneMatch: String?, playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?, like: LikeToggle?,
        ): PeerResponse {
            val body = when {
                path == "/catalog/thumbprint" -> SwarmJson.encodeToString(
                    CatalogThumbprint.serializer(), CatalogThumbprint(library.thumbprint, library.entries.size.toLong()),
                )
                path.startsWith("/play/") -> SwarmJson.encodeToString(
                    PlaybackPlan.serializer(), PlaybackPlan(PlaybackMode.DIRECT, "/stream", 4_000_000, "session"),
                )
                else -> null
            }
            if (path.startsWith("/catalog/changes?")) Thread.sleep(50)
            val status = if (body != null) 200 else if (path.startsWith("/catalog/changes?")) 204 else 404
            val bytes = body.orEmpty().toByteArray()
            return PeerResponse(PeerResponseHeader(status, bytes.size.toLong(), "application/json"), ByteArrayInputStream(bytes))
        }
    }

    @After
    fun stop() {
        serviceGate.countDown()
        service.shutdown()
        proxy.close()
        closeDatabase()
    }

    /** The database is held for the life of the process, which tests share. */
    private fun closeDatabase() {
        val field = AppDatabase::class.java.getDeclaredField("instance").apply { isAccessible = true }
        (field.get(null) as AppDatabase?)?.close()
        field.set(null, null)
    }

    private fun <T> io(block: suspend () -> T): T = runBlocking { block() }

    private fun savedServers() = io { AndroidConnectionStore(application).servers() }

    private fun startWithSavedLibrary(): SwarmViewModel {
        io {
            val connections = AndroidConnectionStore(application)
            connections.saveNewConnection(service.url("/").toString().trimEnd('/'), "TV", "tv", SwarmSummary("swarm", "Den"))
            connections.saveServers(listOf(RosterServer(device, setOf("swarm"))))
            AndroidCatalogCache(application).store(device.deviceId, library)
        }
        val certificate = CertificateFactory.getInstance("X.509").generateCertificate(
            """
            -----BEGIN CERTIFICATE-----
            MIIBGjCBwgIJAMA7AJCfOZyTMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCnN3YXJt
            LXRlc3QwIBcNMjYxMjI0MTYxMjEyWhgPMjEyNjExMzAxNjEyMTJaMBUxEzARBgNV
            BAMMCnN3YXJtLXRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASVZnL9nJgP
            tdogoeESalEQ4u6QbDwqj96jcxzPcq8KuzoZW3lkv27Gv9wU6L+8yuh0+e+etbtT
            3tJAFkHJCBWLMAoGCCqGSM49BAMCA0cAMEQCIHygbAqwNidHWUFLpVg8kAudBL5W
            0vTCQKnyqyM1S+eYAiBov3i+CmXtH4UXxwLCnlF2oxRfYsQZiqImTzrcLO9lYA==
            -----END CERTIFICATE-----
            """.trimIndent().byteInputStream(),
        ) as X509Certificate
        val viewModel = SwarmViewModel(
            InMemoryTokenStore().also { io { it.save("token") } }, "machine", "ab".repeat(32), certificate,
            KeyPairGenerator.getInstance("EC").generateKeyPair().private,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        // Replaced before startup gets past its first disk read.
        val connect = { _: SwarmDevice, _: X509Certificate, _: PrivateKey -> mediaServer }
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(proxy, AndroidCatalogCache(application), connect, { _: String -> }, null, 60_000L, 60_000L, 5_000L)
        ReflectionHelpers.setField(viewModel, "catalogSession", session)
        await("the saved library never appeared") { viewModel.titles().isNotEmpty() }
        return viewModel
    }

    private fun pass(step: Duration = Duration.ofMillis(20)) {
        shadowOf(Looper.getMainLooper()).idleFor(step)
        Thread.sleep(5)
    }

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            pass()
        }
    }

    private fun SwarmViewModel.titles() = (state.value as? UiState.Catalog)?.entries.orEmpty().map { it.entry.title }

    /** What the viewer does while the service has yet to answer, and what they press afterwards. */
    private class Away(val label: String, val leave: (SwarmViewModel) -> Unit, val back: (SwarmViewModel) -> Unit)

    private fun libraryIsGoneAfter(away: Away) {
        val stillOpen = listOf(403 to "the TV was removed", 401 to "the demo ended").associate { (status, reason) ->
            closeDatabase()
            serviceGate = CountDownLatch(1)
            serviceStatus = status
            val viewModel = startWithSavedLibrary()
            away.leave(viewModel)

            serviceGate.countDown()
            await("$reason: the answer was never acted on") { savedServers().isEmpty() }
            repeat(20) { pass() }
            away.back(viewModel)
            // Long enough for anything that asks the service again to have done so.
            repeat(60) { pass(Duration.ofMillis(500)) }
            val titles = viewModel.titles()
            viewModel.viewModelScope.cancel()
            repeat(20) { pass() }
            reason to titles
        }.filterValues { it.isNotEmpty() }
        assertEquals("${away.label}: the library is still open", emptyMap<String, List<String>>(), stillOpen)
    }

    @Test
    fun `music playing over the dashboard does not lead back to a removed server's library`() = libraryIsGoneAfter(
        Away("music playing", { viewModel ->
            viewModel.play((viewModel.state.value as UiState.Catalog).entries.first { it.entry.kind == MediaKind.TRACK })
            await("the song never played") { viewModel.state.value is UiState.Player }
            viewModel.minimizePlayback()
            viewModel.backToDashboard()
        }) { viewModel ->
            viewModel.restoreMinimizedPlayback()
            viewModel.stopPlayback()
        },
    )

    @Test
    fun `cancelling Add Server does not lead back to a removed server's library`() = libraryIsGoneAfter(
        Away("Add Server open", { viewModel ->
            viewModel.backToDashboard()
            viewModel.startActivation("TV")
            await("no code was shown") { viewModel.state.value is UiState.Activating }
        }) { viewModel ->
            viewModel.cancelActivation()
            viewModel.browseCatalog()
        },
    )
}
