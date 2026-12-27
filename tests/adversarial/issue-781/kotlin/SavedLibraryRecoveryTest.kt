package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.hasTestTag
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
import app.swarm.tv.app.ui.screens.CatalogScreen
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
import app.swarm.tv.core.watch.WatchState
import java.io.ByteArrayInputStream
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #781, adversarial: what happens behind the saved library after the
 * first screen, when a server or the service only answers later, or when live
 * data adds a row above an untouched page. Same set-up as the repository's
 * SavedLibraryStartupTest: the real view model, stores and library screen, with
 * only the SWARM service and the media server's wire faked.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class SavedLibraryRecoveryTest {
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
    /** The only address the media server answers at, and the one the service lists. */
    @Volatile private var serverAddress = "192.168.1.2:8544"
    /** Long polls the media server has answered, each over a working connection. */
    private val feedAnswers = AtomicInteger()
    @Volatile private var serviceStatus = 200

    private val saved = listOf(movie("a", "Alpha"), movie("b", "Bravo"), movie("c", "Charlie"))
    @Volatile private var live = CatalogManifest("v1", saved)

    private val service = MockWebServer().apply {
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                serviceGate.await(30, TimeUnit.SECONDS)
                if (request.path?.endsWith("/devices") != true) return MockResponse().setResponseCode(404)
                val body = when (serviceStatus) {
                    200 -> SwarmJson.encodeToString(
                        SwarmDevicesResponse.serializer(),
                        SwarmDevicesResponse(
                            SwarmSummary("swarm", "Den"),
                            listOf(device.copy(metadata = mapOf("peer_addr" to serverAddress))),
                        ),
                    )
                    403 -> """{"code":"forbidden","message":"removed"}"""
                    else -> """{"code":"unavailable","message":"try again later"}"""
                }
                return MockResponse().setResponseCode(serviceStatus).setBody(body)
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
                feedAnswers.incrementAndGet()
                if (path.endsWith("=${manifest.thumbprint}")) {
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
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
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

    private fun show(viewModel: SwarmViewModel) {
        shown = true
        setLibraryScreen(viewModel)
    }

    private fun setLibraryScreen(viewModel: SwarmViewModel) = compose.setContent {
        val state by viewModel.state.collectAsState()
        val watchStates by viewModel.watchStates.collectAsState()
        val library = state as? UiState.Catalog ?: return@setContent
        CatalogScreen(
            entries = library.entries, loading = library.loading, unreachable = library.unreachable,
            playbackError = null, artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
            onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
            onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {}, onBack = {},
            initialFocusMovieKey = null, initialFocusShowKey = null, initialFocusArtistKey = null,
            isLiked = { false }, watchStates = watchStates, watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
            preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
        )
    }

    private fun card(key: String) = compose.onNodeWithTag(UatTestTags.CARD_MOVIE_PREFIX + key)

    private fun awaitUnreachable(viewModel: SwarmViewModel) =
        await("the server was never reported") { viewModel.library()?.unreachable?.map { it.name } == listOf("Den") }

    /** "If no server answers, stay on the saved library with the existing notice
     * for servers that cannot be reached." */
    @Test
    fun `the notice goes once the server can be reached again`() {
        saveHomeNetworkSession()
        serverUp = false
        serverGate.countDown()
        val viewModel = viewModel()
        awaitUnreachable(viewModel)

        serverUp = true
        await("the server was never reached again") { feedAnswers.get() >= 3 }
        await("still said to be out of reach after answering ${feedAnswers.get()} times") {
            viewModel.library()?.unreachable?.isEmpty() == true
        }
        assertEquals(listOf("Alpha", "Bravo", "Charlie"), viewModel.titles())
    }

    /** A TV that starts before its network is ready: nothing answers at first. */
    private fun startWithNothingAnswering(): SwarmViewModel {
        saveSwarmSession()
        serviceStatus = 503
        serverUp = false
        serviceGate.countDown()
        serverGate.countDown()
        return viewModel().also(::awaitUnreachable)
    }

    /** "If the service says this TV was removed, or its demo membership ended,
     * leave the saved library and do what happens today." */
    @Test
    fun `a late service answer that the TV was removed leaves the library`() {
        val viewModel = startWithNothingAnswering()
        serviceStatus = 403
        await("the library stayed up after the service said the TV was removed") {
            viewModel.state.value is UiState.Dashboard
        }
    }

    /** "Connect in the background". */
    @Test
    fun `a late service answer with the server's new address connects the library`() {
        val viewModel = startWithNothingAnswering()
        live = CatalogManifest("v2", saved + movie("d", "Delta"))
        serverAddress = "192.168.1.9:8544"
        serverUp = true
        serviceStatus = 200
        await("the library never connected: ${viewModel.titles()}") { viewModel.titles()?.contains("Delta") == true }
    }

    /** "When live data arrives, update the page without moving focus, scrolling,
     * or flashing a loading screen." */
    @Test
    fun `live data that adds a row on top leaves focus on an untouched page`() {
        // Started earlier on this TV, but missing from the saved copy.
        io { AndroidWatchStateStore(application).set("fp-z", WatchState(600.0, 6000.0, watched = false, updatedAt = 5)) }
        saveSwarmSession()
        val viewModel = viewModel()
        show(viewModel)
        awaitLibrary(viewModel)
        // The page is prepared in the background (#784), after the library is there.
        await("the first card never took focus") {
            compose.onAllNodes(hasTestTag(UatTestTags.CARD_MOVIE_PREFIX + "a") and isFocused())
                .fetchSemanticsNodes().isNotEmpty()
        }
        card("a").assertIsFocused()

        live = CatalogManifest("v2", saved + movie("z", "Zulu"))
        serverGate.countDown()
        serviceGate.countDown()
        await("live data never arrived") { viewModel.titles()?.contains("Zulu") == true }
        repeat(10) { idle() }
        card("a").assertIsFocused()
    }
}
