package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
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
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.data.db.AppDatabase
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.MovieDetailScreen
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.peer.ByteRange
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.CatalogThumbprint
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PeerResponseHeader
import app.swarm.tv.core.peer.PlaybackPreferences
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmDevicesResponse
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
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #781, adversarial: the saved library can be used before anything is
 * connected, so live data and returning servers often arrive while the viewer
 * is on another page. Same set-up as the repository's SavedLibraryStartupTest:
 * the real view model, stores and screens, with only the SWARM service, the
 * media server's wire and what discovery reports faked.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class SavedLibraryElsewhereTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val proxy = PeerLoopbackProxy.start()

    private val lanServer = LanServer("swarm", "Den", "192.168.1.2", 8544, 8545, "cd".repeat(32))
    private val device = SwarmDevice(
        "server", "Den", DeviceType.SERVER, "cd".repeat(32), online = true,
        metadata = mapOf("peer_addr" to "192.168.1.2:8544"),
    )

    /** Closed until a test lets the service and the media server answer. */
    private val serviceGate = CountDownLatch(1)
    private val serverGate = CountDownLatch(1)

    /** While false the media server cannot be connected to at all. */
    @Volatile private var serverUp = true
    /** The only address the media server answers at. */
    @Volatile private var serverAddress = "192.168.1.2:8544"
    /** Long polls answered for the newest library, so the app already holds it. */
    private val feedAnswers = AtomicInteger()

    private val saved = listOf(movie("a", "Alpha"), movie("b", "Bravo"), movie("c", "Charlie"))
    @Volatile private var live = CatalogManifest("v1", saved)

    private val service = MockWebServer().apply {
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                serviceGate.await(30, TimeUnit.SECONDS)
                if (request.path?.endsWith("/devices") != true) return MockResponse().setResponseCode(404)
                val body = SwarmJson.encodeToString(
                    SwarmDevicesResponse.serializer(),
                    SwarmDevicesResponse(SwarmSummary("swarm", "Den"), listOf(device)),
                )
                return MockResponse().setBody(body)
            }
        }
        start()
    }

    private val mediaServer = object : PeerConnection {
        override fun request(
            path: String, range: ByteRange?, ifNoneMatch: String?, playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?, like: LikeToggle?,
        ): PeerResponse {
            val manifest = live
            if (path.startsWith("/catalog/changes?")) {
                Thread.sleep(50) // A real server holds a quiet poll for longer.
                if (path.endsWith("=${manifest.thumbprint}")) {
                    if (manifest.thumbprint == "v2") feedAnswers.incrementAndGet()
                    return PeerResponse(PeerResponseHeader(204, 0, "application/json"), ByteArrayInputStream(ByteArray(0)))
                }
            }
            val body = when {
                path.startsWith("/catalog/changes?") ->
                    SwarmJson.encodeToString(CatalogManifest.serializer(), manifest.copy(reset = true))
                path == "/catalog/thumbprint" -> SwarmJson.encodeToString(
                    CatalogThumbprint.serializer(), CatalogThumbprint(manifest.thumbprint, manifest.entries.size.toLong()),
                )
                path == "/catalog/manifest" -> SwarmJson.encodeToString(CatalogManifest.serializer(), manifest)
                else -> null
            }
            val bytes = body.orEmpty().toByteArray()
            return PeerResponse(
                PeerResponseHeader(if (body == null) 404 else 200, bytes.size.toLong(), "application/json"),
                ByteArrayInputStream(bytes),
            )
        }
    }

    @Before
    fun freshDatabase() = closeDatabase()

    @After
    fun stop() {
        serviceGate.countDown()
        serverGate.countDown()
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

    private fun movie(key: String, title: String) = CatalogEntry(key, "fp-$key", MediaKind.MOVIE, title, size = 1)

    private fun <T> io(block: suspend () -> T): T = runBlocking { block() }

    private fun saveSwarmSession() = io {
        val connections = AndroidConnectionStore(application)
        connections.saveNewConnection(service.url("/").toString().trimEnd('/'), "TV", "tv", SwarmSummary("swarm", "Den"))
        connections.saveServers(listOf(RosterServer(device, setOf("swarm"))))
        AndroidCatalogCache(application).store(device.deviceId, CatalogManifest("v1", saved))
    }

    private fun saveHomeNetworkSession() = io {
        AndroidLanConnectionStore(application).save(lanServer, "TV")
        AndroidCatalogCache(application).store(lanServer.asSwarmDevice().deviceId, CatalogManifest("v1", saved))
    }

    private val discovery = LanDiscoveryManager(application)

    private fun viewModel(): SwarmViewModel {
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
        val tokens = InMemoryTokenStore().also { io { it.save("token") } }
        val viewModel = SwarmViewModel(
            tokens, "machine", "ab".repeat(32), certificate,
            KeyPairGenerator.getInstance("EC").generateKeyPair().private,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), discovery,
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        // Replaced before startup gets past its first disk read.
        val connect = { target: SwarmDevice, _: X509Certificate, _: PrivateKey ->
            serverGate.await(30, TimeUnit.SECONDS)
            mediaServer.takeIf { serverUp && target.metadata["peer_addr"] == serverAddress }
        }
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(proxy, AndroidCatalogCache(application), connect, { _: String -> }, null, 60_000L, 60_000L, 5_000L)
        ReflectionHelpers.setField(viewModel, "catalogSession", session)
        return viewModel
    }

    private var shown = false

    private fun idle() {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(20))
        if (shown) compose.waitForIdle()
    }

    private fun settle() = repeat(20) { idle(); Thread.sleep(10) }

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            idle()
            Thread.sleep(5)
        }
    }

    private fun SwarmViewModel.library() = state.value as? UiState.Catalog

    private fun SwarmViewModel.titles() = library()?.entries?.map { it.entry.title }

    private fun awaitLibrary(viewModel: SwarmViewModel) =
        await("the saved library never appeared") { viewModel.library() != null }

    /** Lets everything answer, with a changed library, and waits until the app has all of it. */
    private fun connectWith(entries: List<CatalogEntry>) {
        live = CatalogManifest("v2", entries)
        serverGate.countDown()
        serviceGate.countDown()
        await("live data never arrived") { feedAnswers.get() >= 2 }
        settle()
    }

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    /** "Connect in the background" and "stay on the saved library with the existing
     * notice for servers that cannot be reached": once it can be, neither is true. */
    @Test
    fun `a server found again while a movie page is open connects the library`() {
        saveHomeNetworkSession()
        serverUp = false
        serverGate.countDown()
        val viewModel = viewModel()
        await("the server was never reported") { viewModel.library()?.unreachable?.isNotEmpty() == true }
        settle()
        viewModel.openMovieDetail(viewModel.library()!!.entries.first())

        // It comes back with a new address, which discovery reports once.
        live = CatalogManifest("v2", saved + movie("d", "Delta"))
        serverAddress = "192.168.1.9:8544"
        serverUp = true
        ReflectionHelpers.getField<MutableStateFlow<List<LanServer>>>(discovery, "_servers").value =
            listOf(lanServer.copy(host = "192.168.1.9"))
        settle()
        assertTrue("${viewModel.state.value}", viewModel.state.value is UiState.MovieDetail)
        viewModel.backFromMovieDetail()

        await("the library never connected: ${viewModel.titles()}") { viewModel.titles()?.contains("Delta") == true }
        await("the notice stayed") { viewModel.library()?.unreachable?.isEmpty() == true }
    }

    /** "When live data arrives, update the page without moving focus, scrolling,
     * or flashing a loading screen." */
    @Test
    fun `live data that changes an open movie leaves focus where it was`() {
        saveSwarmSession()
        val viewModel = viewModel()
        awaitLibrary(viewModel)
        viewModel.openMovieDetail(viewModel.library()!!.entries.first())
        shown = true
        compose.setContent {
            val state by viewModel.state.collectAsState()
            val detail = state as? UiState.MovieDetail ?: return@setContent
            MovieDetailScreen(
                detail.entry, detail.extras, artworkUrl = { null }, backdropUrl = { null }, onPlay = {}, onBack = {},
                onReportProblem = { _, _ -> }, isLiked = false, onToggleLike = {}, isWatchlisted = false,
                onToggleWatchlist = {},
            )
        }
        settle()
        press(KeyEvent.KEYCODE_DPAD_RIGHT)
        compose.onNodeWithTag(UatTestTags.MOVIE_DETAIL_LIKE_BUTTON).assertIsFocused()

        connectWith(listOf(movie("a", "Alpha Two")) + saved.drop(1))
        await("the open movie was not updated") {
            (viewModel.state.value as? UiState.MovieDetail)?.entry?.entry?.title == "Alpha Two"
        }
        settle()
        compose.onNodeWithTag(UatTestTags.MOVIE_DETAIL_LIKE_BUTTON).assertIsFocused()
    }

    /** "When live data arrives, update the page". */
    @Test
    fun `live data that arrives while Buzz is open is in the library afterwards`() {
        saveSwarmSession()
        val viewModel = viewModel()
        awaitLibrary(viewModel)
        viewModel.startBuzz("choose")
        assertTrue("${viewModel.state.value}", viewModel.state.value is UiState.Buzz)

        connectWith(saved + movie("d", "Delta"))
        viewModel.backFromBuzz()
        await("still the saved library after connecting: ${viewModel.titles()}") {
            viewModel.titles()?.contains("Delta") == true
        }
    }
}
