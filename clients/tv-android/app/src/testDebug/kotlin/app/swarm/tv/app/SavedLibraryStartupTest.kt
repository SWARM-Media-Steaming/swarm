package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.viewModelScope
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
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
import app.swarm.tv.app.data.db.RosterServerEntity
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.CatalogScreen
import app.swarm.tv.app.ui.screens.MovieDetailScreen
import app.swarm.tv.app.ui.screens.MovieShelfScreen
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.catalog.FIRST_LIBRARY_LOAD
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
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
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
 * Issue #781: a cold start shows the library saved on the TV before any
 * network answer, and connects behind it. The real view model, stores and
 * library screen; only the SWARM service and the media server's wire are faked.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class SavedLibraryStartupTest {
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
    @Volatile private var serviceGate = CountDownLatch(1)
    @Volatile private var serverGate = CountDownLatch(1)
    /** Open unless a test holds back the answer to a request to play. */
    @Volatile private var playGate = CountDownLatch(0)
    /** Open unless a test holds back the library itself, but not what plays from it. */
    @Volatile private var libraryGate = CountDownLatch(0)
    @Volatile private var playRefused = false

    /** While false the media server cannot be connected to at all. */
    @Volatile private var serverUp = true
    /** The only address the media server answers at, and the one the service lists. */
    @Volatile private var serverAddress = "192.168.1.2:8544"
    @Volatile private var serviceStatus = 200
    /** What the service says of the media server, apart from its address. */
    @Volatile private var listedAs = device

    /** A second server, only approved over the home network, with a library of its own. */
    private val otherServer = LanServer("other", "Attic", "192.168.1.3", 8544, 8545, "ef".repeat(32))
    private val otherLibrary = CatalogManifest("other", listOf(song("o", "Other Song")))

    private val saved = listOf(movie("a", "Alpha"), movie("b", "Bravo"), movie("c", "Charlie"))
    @Volatile private var live = CatalogManifest("v1", saved)
    /** The library version the app holds, going by what it last asked for changes since. */
    @Volatile private var held = ""

    private val service = MockWebServer().apply {
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                if (request.path?.startsWith("/api/v1/activations") == true) return addServerCode(request)
                serviceGate.await(30, TimeUnit.SECONDS)
                if (request.path?.endsWith("/devices") != true) return MockResponse().setResponseCode(404)
                val body = when (serviceStatus) {
                    200 -> SwarmJson.encodeToString(
                        SwarmDevicesResponse.serializer(),
                        SwarmDevicesResponse(
                            SwarmSummary("swarm", "Den"),
                            // As the real service does, a server that is off is listed without an address.
                            listOf(
                                if (serverUp) listedAs.copy(metadata = listedAs.metadata + ("peer_addr" to serverAddress))
                                else listedAs.copy(online = false, metadata = listedAs.metadata - "peer_addr"),
                            ),
                        ),
                    )
                    403 -> """{"code":"forbidden","message":"removed"}"""
                    503 -> """{"code":"unavailable","message":"try again later"}"""
                    else -> """{"code":"unauthorized","message":"unknown access token"}"""
                }
                return MockResponse().setResponseCode(serviceStatus).setBody(body)
            }
        }
        start()
    }

    /** A server's owner has entered the code this TV shows. */
    @Volatile private var codeTaken = false

    private fun addServerCode(request: RecordedRequest) = MockResponse().setBody(
        if (request.method == "POST") {
            SwarmJson.encodeToString(
                CreateActivationResponse.serializer(),
                CreateActivationResponse("id", "ABCD", "poll", "new-token", "2099-01-01T00:00:00Z"),
            )
        } else {
            SwarmJson.encodeToString(
                ActivationStatusResponse.serializer(),
                if (codeTaken) {
                    ActivationStatusResponse(ActivationStatus.APPROVED, "tv", SwarmSummary("swarm", "Den"), "2099-01-01T00:00:00Z")
                } else {
                    ActivationStatusResponse(ActivationStatus.PENDING, expiresAt = "2099-01-01T00:00:00Z")
                },
            )
        },
    )

    /** What was asked of a server about working away from home, and whether it knows the question. */
    private val awayRequests = java.util.concurrent.CopyOnWriteArrayList<String>()
    @Volatile private var setsUpAway = false

    private fun mediaServer(library: () -> CatalogManifest) = object : PeerConnection {
        override fun request(
            path: String, range: ByteRange?, ifNoneMatch: String?, playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?, like: LikeToggle?,
        ): PeerResponse {
            if (path.startsWith("/catalog/")) libraryGate.await(30, TimeUnit.SECONDS)
            val manifest = library()
            // A quiet long poll, as a real server holds one.
            if (path.startsWith("/catalog/changes?") && path.endsWith("=${manifest.thumbprint}")) {
                held = manifest.thumbprint
                Thread.sleep(50)
                return PeerResponse(PeerResponseHeader(204, 0, "application/json"), ByteArrayInputStream(ByteArray(0)))
            }
            if (path.startsWith("/activation/remote") && setsUpAway) {
                awayRequests += path
                if (path.endsWith("/ABCD")) codeTaken = true
                return PeerResponse(PeerResponseHeader(204, 0, "application/json"), ByteArrayInputStream(ByteArray(0)))
            }
            if (path.startsWith("/play/")) playGate.await(30, TimeUnit.SECONDS)
            val body = when {
                path == "/catalog/thumbprint" -> SwarmJson.encodeToString(
                    CatalogThumbprint.serializer(), CatalogThumbprint(manifest.thumbprint, manifest.entries.size.toLong()),
                )
                path == "/catalog/manifest" -> SwarmJson.encodeToString(CatalogManifest.serializer(), manifest)
                path.startsWith("/play/") && !playRefused -> SwarmJson.encodeToString(
                    PlaybackPlan.serializer(), PlaybackPlan(PlaybackMode.DIRECT, "/stream", 4_000_000, "session"),
                )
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
        playGate.countDown()
        libraryGate.countDown()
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

    private fun song(key: String, title: String) = CatalogEntry(key, "fp-$key", MediaKind.TRACK, title, size = 1)

    private fun <T> io(block: suspend () -> T): T = runBlocking { block() }

    private fun saveSwarmSession(library: List<CatalogEntry>? = saved) = io {
        val connections = AndroidConnectionStore(application)
        connections.saveNewConnection(service.url("/").toString().trimEnd('/'), "TV", "tv", SwarmSummary("swarm", "Den"))
        connections.saveServers(listOf(RosterServer(device, setOf("swarm"))))
        if (library != null) AndroidCatalogCache(application).store(device.deviceId, CatalogManifest("v1", library))
    }

    private fun saveHomeNetworkSession(library: List<CatalogEntry> = saved) = io {
        AndroidLanConnectionStore(application).save(lanServer, "TV")
        AndroidCatalogCache(application).store(lanServer.asSwarmDevice().deviceId, CatalogManifest("v1", library))
    }

    private val discovery = LanDiscoveryManager(application)

    private fun viewModel(serviceUrl: String = ""): SwarmViewModel {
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
            AndroidCatalogCache(application), serviceUrl, { "" },
        )
        // Replaced before startup gets past its first disk read.
        val connect = { target: SwarmDevice, _: X509Certificate, _: PrivateKey ->
            serverGate.await(30, TimeUnit.SECONDS)
            when (target.metadata["peer_addr"]) {
                serverAddress -> mediaServer { live }.takeIf { serverUp }
                "192.168.1.3:8544" -> mediaServer { otherLibrary }
                else -> null
            }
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

    private var onScreen by mutableStateOf<SwarmViewModel?>(null)

    private fun show(viewModel: SwarmViewModel) {
        onScreen = viewModel
        if (!shown) compose.setContent { onScreen?.let { key(it) { LibraryScreen(it) } } }
        shown = true
    }

    @Composable
    private fun LibraryScreen(viewModel: SwarmViewModel) {
        val state by viewModel.state.collectAsState()
        val watchStates by viewModel.watchStates.collectAsState()
        (state as? UiState.MovieShelf)?.let {
            MovieShelfScreen(it.movies, artworkUrl = { null }, onOpenMovie = {}, onBack = {})
        }
        val library = state as? UiState.Catalog ?: return
        CatalogScreen(
            entries = library.entries, loading = library.loading, firstLoad = library.firstLoad, unreachable = library.unreachable,
            playbackError = null, artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
            onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
            onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {}, onBack = {},
            initialFocusMovieKey = null, initialFocusShowKey = null, initialFocusArtistKey = null,
            isLiked = { false }, watchStates = watchStates, watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
            preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
            restriction = library.restriction, pages = viewModel.catalogPages,
        )
    }

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    /** Ends one case of a table, so the next starts as a fresh launch of the app. */
    private fun finish(viewModel: SwarmViewModel) {
        viewModel.viewModelScope.cancel()
        repeat(20) { idle(); Thread.sleep(10) }
        closeDatabase()
        // Anything still held back would otherwise keep waiting on a gate nothing opens.
        serviceGate.countDown()
        serverGate.countDown()
        serviceGate = CountDownLatch(1)
        serverGate = CountDownLatch(1)
        held = ""
    }

    private fun SwarmViewModel.playing(key: String) = (state.value as? UiState.Player)?.entry?.entry?.entryKey == key

    private fun SwarmViewModel.start(key: String) {
        serverGate.countDown()
        play(library()!!.entries.first { it.entry.entryKey == key })
        await("$key never played: ${state.value}") { playing(key) }
    }

    private fun card(key: String) = compose.onNodeWithTag(UatTestTags.CARD_MOVIE_PREFIX + key)

    @Test
    fun `the saved library shows with every network call blocked, then updates without moving focus`() {
        saveSwarmSession()
        val viewModel = viewModel()
        show(viewModel)
        awaitLibrary(viewModel)
        assertEquals(listOf("Alpha", "Bravo", "Charlie"), viewModel.titles())
        press(KeyEvent.KEYCODE_DPAD_RIGHT)
        card("b").assertIsFocused()

        // A new title sorts ahead of the focused one, and that one is renamed.
        live = CatalogManifest("v2", listOf(movie("d", "Able"), saved[0], movie("b", "Bravo Two"), saved[2]))
        serverGate.countDown()
        serviceGate.countDown()
        await("live data never arrived") { viewModel.titles()?.contains("Bravo Two") == true }
        repeat(10) { idle() }

        assertTrue(compose.onAllNodesWithText("Bravo Two").fetchSemanticsNodes().isNotEmpty())
        card("b").assertIsFocused()
        assertEquals(false, viewModel.library()?.loading)
    }

    @Test
    fun `a new TV shows a code, opens the library of the server that takes it, and remembers that server`() {
        serverGate.countDown()
        serviceGate.countDown()
        val viewModel = viewModel(serviceUrl = service.url("/").toString())
        await("setup never opened") { viewModel.state.value is UiState.Dashboard }
        viewModel.viewModelScope.launch { viewModel.showServerCode("TV") }
        await("no code was shown") { viewModel.serverCode.value.code == "ABCD" }

        codeTaken = true
        await("the library never opened") { viewModel.titles() == listOf("Alpha", "Bravo", "Charlie") }
        finish(viewModel)

        val restarted = viewModel()
        awaitLibrary(restarted)
        assertEquals(listOf("Alpha", "Bravo", "Charlie"), restarted.titles())
        finish(restarted)
    }

    @Test
    fun `a library this TV has never loaded gets the time it needs and says why it is slow`() {
        libraryGate = CountDownLatch(1)
        serverGate.countDown()
        val viewModel = viewModel()
        await("setup never opened") { viewModel.state.value is UiState.Dashboard }
        viewModel.connectLanServer(lanServer, "TV")
        await("connecting never said it was the first load") { viewModel.firstLibraryLoad.value }

        // 27,000 items took a Fire TV Stick this long.
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(30))
        libraryGate.countDown()
        await("the library never opened") { viewModel.titles() == listOf("Alpha", "Bravo", "Charlie") }
        assertEquals(false, viewModel.firstLibraryLoad.value)
        finish(viewModel)

        // Added with a SWARM code instead, the library page is what waits.
        io { AndroidCatalogCache(application).remove(device.deviceId) }
        saveSwarmSession(library = null)
        libraryGate = CountDownLatch(1)
        serviceGate.countDown()
        serverGate.countDown()
        val added = viewModel()
        show(added)
        await("the library page never said it was the first load") {
            compose.onAllNodesWithText(FIRST_LIBRARY_LOAD).fetchSemanticsNodes().isNotEmpty()
        }
        libraryGate.countDown()
        await("the library never opened") { added.titles() == listOf("Alpha", "Bravo", "Charlie") }
        assertTrue(compose.onAllNodesWithText(FIRST_LIBRARY_LOAD).fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun `whatever has focus stays where it is on screen as live data arrives around it`() {
        fun movies(genre: String, numbers: IntRange) =
            numbers.map { movie("$genre-$it", "$genre $it").copy(genres = listOf(genre)) }
        // Started earlier on this TV, but missing from the saved copy: it brings the Continue Watching row.
        io { AndroidWatchStateStore(application).set("fp-z", WatchState(600.0, 6000.0, watched = false, updatedAt = 5)) }
        val started = listOf(movie("z", "Zulu"))
        val before = movies("Comedy", 11..17) + movies("Drama", 11..16)
        val card = UatTestTags.CARD_MOVIE_PREFIX
        val (up, down, right, ok) = listOf(
            KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_DPAD_CENTER,
        )
        class Focus(
            val label: String,
            val tag: String,
            val added: List<CatalogEntry>,
            val keys: List<Int> = emptyList(),
            val open: (SwarmViewModel) -> Unit = {},
        )
        listOf(
            Focus("an untouched page, with a row arriving above", card + "Comedy-11", started),
            Focus("a category, with a row arriving below", UatTestTags.FILTER_GENRE_PREFIX + "Comedy", started, listOf(up)),
            Focus("a lower row, with rows arriving above", card + "Comedy-11", movies("Action", 1..9) + movies("Horror", 1..8), listOf(down)),
            Focus("a card along a row, with titles arriving before it", card + "Comedy-15", movies("Comedy", 111..117), List(4) { right }),
            // Ten, because a row of the grid holds five.
            Focus("a picked category's second line, with lines arriving above", card + "Comedy-16", movies("Comedy", 111..120), listOf(up, ok, down, down)),
            Focus("the full grid's second line, with lines arriving above", UatTestTags.GRID_MOVIE_PREFIX + "Comedy-16", movies("Comedy", 111..120), listOf(down)) {
                it.openMovieShelf()
            },
        ).forEach { case ->
            saveSwarmSession(before)
            live = CatalogManifest("v1", before)
            val viewModel = viewModel()
            awaitLibrary(viewModel)
            case.open(viewModel)
            show(viewModel)
            // The page is prepared on another thread, and a key pressed before it is up goes nowhere.
            await("${case.label}: nothing took focus") {
                compose.onAllNodes(isFocused()).fetchSemanticsNodes().isNotEmpty()
            }
            repeat(10) { idle() }
            case.keys.forEach {
                press(it)
                // OK picks a category, whose page is prepared on another thread too.
                if (it == ok) await("${case.label}: never opened") { viewModel.catalogPages.page?.input?.genre != null }
                repeat(10) { idle() }
            }
            // The same title can be in several rows.
            fun place() = compose.onAllNodes(hasTestTag(case.tag) and isFocused()).fetchSemanticsNodes().map { it.boundsInRoot }
            val place = place()
            assertEquals("${case.label}: not focused to begin with", 1, place.size)

            live = CatalogManifest("v2", before + case.added)
            serverGate.countDown()
            serviceGate.countDown()
            await("${case.label}: live data never arrived") { held == "v2" }
            repeat(10) { idle() }
            assertEquals(case.label, place, place())
            finish(viewModel)
        }
    }

    @Test
    fun `live data that changes an open movie leaves focus where it was`() {
        saveSwarmSession()
        val viewModel = viewModel()
        awaitLibrary(viewModel)
        viewModel.openMovieDetail(viewModel.library()!!.entries.first())
        shown = true
        compose.setContent {
            val state by viewModel.state.collectAsState()
            val movie = state as? UiState.MovieDetail ?: return@setContent
            MovieDetailScreen(
                movie.entry, movie.extras, artworkUrl = { null }, backdropUrl = { null }, onPlay = {}, onBack = {},
                onReportProblem = { _, _ -> }, isLiked = false, onToggleLike = {}, isWatchlisted = false,
                onToggleWatchlist = {},
            )
        }
        repeat(10) { idle() }
        press(KeyEvent.KEYCODE_DPAD_RIGHT)
        compose.onNodeWithTag(UatTestTags.MOVIE_DETAIL_LIKE_BUTTON).assertIsFocused()

        live = CatalogManifest("v2", listOf(movie("a", "Alpha Two")) + saved.drop(1))
        serverGate.countDown()
        serviceGate.countDown()
        await("live data never arrived") {
            (viewModel.state.value as? UiState.MovieDetail)?.entry?.entry?.title == "Alpha Two"
        }
        repeat(10) { idle() }
        compose.onNodeWithTag(UatTestTags.MOVIE_DETAIL_LIKE_BUTTON).assertIsFocused()
    }

    @Test
    fun `live data that arrives while the viewer is elsewhere is in the library afterwards`() {
        val song = song("s", "Song")
        class Away(val label: String, val leave: (SwarmViewModel) -> Unit, val back: (SwarmViewModel) -> Unit)
        listOf(
            Away("a movie page", { it.openMovieDetail(it.library()!!.entries.first()) }) { it.backFromMovieDetail() },
            Away("Buzz", { it.startBuzz("choose") }) { it.backFromBuzz() },
            Away("minimized music", { it.start("s"); it.minimizePlayback() }) {
                it.restoreMinimizedPlayback()
                it.stopPlayback()
            },
            Away("the gap between two streams", {
                it.start("a")
                playGate = CountDownLatch(1)
                it.playPauseRecommendation(it.state.value.let { state -> (state as UiState.Player).recommendations.first() })
                assertEquals(UiState.PlaybackLoading, it.state.value)
            }) {
                playGate.countDown()
                await("the next stream never started") { it.state.value is UiState.Player }
                it.stopPlayback()
            },
        ).forEach { case ->
            saveSwarmSession(saved + song)
            live = CatalogManifest("v1", saved + song)
            val viewModel = viewModel()
            awaitLibrary(viewModel)
            case.leave(viewModel)

            live = CatalogManifest("v2", saved + song + movie("d", "Delta"))
            serverGate.countDown()
            serviceGate.countDown()
            await("${case.label}: live data never arrived") { held == "v2" }
            case.back(viewModel)
            assertTrue("${case.label}: ${viewModel.titles()}", viewModel.titles()?.contains("Delta") == true)
            finish(viewModel)
        }
    }

    @Test
    fun `a server found again while a movie page is open connects the library`() {
        saveHomeNetworkSession()
        serverUp = false
        serverGate.countDown()
        val viewModel = viewModel()
        await("the server was never reported") { viewModel.library()?.unreachable?.isNotEmpty() == true }
        viewModel.openMovieDetail(viewModel.library()!!.entries.first())

        // Discovery reports its new address once.
        live = CatalogManifest("v2", saved + movie("d", "Delta"))
        serverAddress = "192.168.1.9:8544"
        serverUp = true
        ReflectionHelpers.getField<MutableStateFlow<List<LanServer>>>(discovery, "_servers").value =
            listOf(lanServer.copy(host = "192.168.1.9"))
        await("the library never connected") { held == "v2" }
        viewModel.backFromMovieDetail()
        assertEquals(listOf("Alpha", "Bravo", "Charlie", "Delta"), viewModel.titles())
        assertEquals(emptyList<SwarmDevice>(), viewModel.library()?.unreachable)
    }

    /** Issue #907. The rules are shared with the phone apps, whose tests cover them. */
    @Test
    fun `a server approved at home is used through the service as well, without leaving the page`() {
        saveHomeNetworkSession()
        setsUpAway = true
        serverGate.countDown()
        serviceGate.countDown()
        val viewModel = viewModel(serviceUrl = service.url("/").toString())
        await("the home server never answered") { held == "v1" }
        assertEquals("true", viewModel.library()?.devices?.single()?.metadata?.get("lan_only"))
        val open = viewModel.library()!!.entries.first()
        viewModel.openMovieDetail(open)

        fun entry() = (viewModel.state.value as UiState.MovieDetail).entry
        await("the server was never set up for away") { entry().sources == listOf(device.deviceId) }
        assertEquals(listOf("/activation/remote", "/activation/remote/ABCD"), awayRequests.toList())
        assertEquals(open.fingerprint, entry().fingerprint)
        viewModel.backFromMovieDetail()
        assertEquals(listOf("Alpha", "Bravo", "Charlie"), viewModel.titles())
        assertEquals(null, viewModel.library()?.devices?.single()?.metadata?.get("lan_only"))
        // Both approvals are kept for the next start.
        await("the approval was not saved") {
            io { AndroidConnectionStore(application).servers() }.map { it.device.deviceId } == listOf(device.deviceId)
        }
        assertEquals(listOf("Den"), io { AndroidLanConnectionStore(application).all() }.map { it.server.name })
    }

    @Test
    fun `the app opens whatever a server says of itself, and whatever was saved of it`() {
        // Android can't read back a row over about 2 MB.
        val tooLong = "x".repeat(3_000_000)
        class Case(val label: String, val listedAs: SwarmDevice, val savedAs: String? = null, val remembered: Boolean = true)
        listOf(
            Case(
                "3 MB of details, each as long as the service allows",
                device.copy(metadata = (1..3_000).associate { "note-$it" to "x".repeat(1_000) }),
            ),
            Case("a name too long to keep", device.copy(name = tooLong), remembered = false),
            Case("an entry already saved that is too long to read", device, savedAs = tooLong),
        ).forEach { case ->
            saveSwarmSession()
            case.savedAs?.let {
                val entry = RosterServerEntity(device.certFingerprint, it)
                io { AppDatabase.getInstance(application).rosterServerDao().insertAll(listOf(entry)) }
            }
            listedAs = case.listedAs
            serverGate.countDown()
            serviceGate.countDown()
            val first = viewModel()
            await("${case.label}: never connected") { first.titles() != null && held == "v1" }
            finish(first)

            // The next launch, with every network call blocked again.
            val next = viewModel()
            if (!case.remembered) {
                serverGate.countDown()
                serviceGate.countDown()
            }
            await("${case.label}: the app did not open again") { next.titles() == listOf("Alpha", "Bravo", "Charlie") }
            finish(next)
        }
    }

    @Test
    fun `with no server answering, a home network TV stays on its saved library and names the server`() {
        saveHomeNetworkSession()
        serverUp = false
        serverGate.countDown()
        val viewModel = viewModel()
        await("the server was never reported") { viewModel.library()?.unreachable?.isNotEmpty() == true }
        assertEquals(listOf("Alpha", "Bravo", "Charlie"), viewModel.titles())
        assertEquals(listOf("Den"), viewModel.library()?.unreachable?.map { it.name })

        serverUp = true
        await("the notice stayed after the server came back") { viewModel.library()?.unreachable?.isEmpty() == true }
    }

    @Test
    fun `an open grid of all shows never gains a show that is only specials from live data`() {
        fun episode(show: String, season: Int) = CatalogEntry(
            show, "fp-$show", MediaKind.EPISODE, show, size = 1, showTitle = show, season = season, episode = 1,
            genres = listOf("Drama"),
        )
        val before = listOf(episode("Kept", 1))
        fun SwarmViewModel.grid() = (state.value as UiState.ShowShelf).shows.map { it.show }
        listOf<Pair<String, (SwarmViewModel) -> Unit>>(
            "every show" to { it.openShowShelf() },
            "one category" to { it.openShowShelf(title = "Drama", scopedToGenre = true) },
        ).forEach { (label, open) ->
            saveSwarmSession(before)
            live = CatalogManifest("v1", before)
            val viewModel = viewModel()
            awaitLibrary(viewModel)
            open(viewModel)

            live = CatalogManifest("v2", before + episode("New", 1) + episode("Specials", 0))
            serverGate.countDown()
            serviceGate.countDown()
            await("$label: live data never arrived") { "New" in viewModel.grid() }
            assertEquals(label, listOf("Kept", "New"), viewModel.grid())
            finish(viewModel)
        }
    }

    @Test
    fun `a server coming back leaves the groups of an open show or artist as they were`() {
        val episode = CatalogEntry("e", "fp-e", MediaKind.EPISODE, "Pilot", size = 1, showTitle = "Show", season = 1, episode = 1)
        val track = song("s", "Song").copy(artist = "Artist", album = "Album", trackNumber = 1)
        val library = listOf(episode, track)
        // Regrouping, which is too slow for the main thread, would make new lists.
        class Page(val label: String, val open: (SwarmViewModel) -> Unit, val groups: (UiState) -> List<Any>?)
        listOf(
            Page("a show", {
                it.openShowSeasons(CatalogGrouping.browsableShows(it.library()!!.entries).single())
            }) { (it as? UiState.ShowSeasons)?.shows },
            Page("an artist", {
                it.openArtistAlbums(CatalogGrouping.groupTracksByArtistAlbum(it.library()!!.entries).single())
            }) { (it as? UiState.ArtistAlbums)?.artists },
        ).forEach { page ->
            saveHomeNetworkSession(library)
            live = CatalogManifest("v1", library)
            serverUp = false
            serverGate.countDown()
            val viewModel = viewModel()
            await("${page.label}: the server was never reported") { viewModel.library()?.unreachable?.isNotEmpty() == true }
            page.open(viewModel)
            val before = page.groups(viewModel.state.value)

            serverUp = true
            await("${page.label}: the server never came back") { viewModel.unreachableServerFingerprints.value.isEmpty() }
            assertTrue(page.label, before != null && before === page.groups(viewModel.state.value))
            finish(viewModel)
        }
    }

    @Test
    fun `a service that only answers later is still acted on`() {
        class Late(val label: String, val first: Int, val status: Int, val address: String, val done: (SwarmViewModel) -> Boolean)
        val connected = { viewModel: SwarmViewModel ->
            viewModel.titles()?.contains("Delta") == true && viewModel.library()?.unreachable?.isEmpty() == true
        }
        listOf(
            Late("this TV was removed", 503, 403, "192.168.1.2:8544") { it.state.value is UiState.Dashboard },
            Late("the server has a new address", 503, 200, "192.168.1.9:8544", connected),
            Late("the server was switched on after the TV", 200, 200, "192.168.1.2:8544", connected),
        ).forEach { case ->
            saveSwarmSession()
            serviceStatus = case.first
            serverUp = false
            serverAddress = "192.168.1.2:8544"
            live = CatalogManifest("v1", saved)
            serviceGate.countDown()
            serverGate.countDown()
            val viewModel = viewModel()
            await("${case.label}: the server was never reported") {
                viewModel.library()?.unreachable?.isNotEmpty() == true
            }

            live = CatalogManifest("v2", saved + movie("d", "Delta"))
            serverAddress = case.address
            serverUp = true
            serviceStatus = case.status
            await(case.label) { case.done(viewModel) }
            finish(viewModel)
        }
    }

    @Test
    fun `nothing leads back to the library of a server that no longer lists this TV`() {
        var status = 0
        class Place(val label: String, val leave: (SwarmViewModel) -> Unit, val back: (SwarmViewModel) -> Unit)
        val overDashboard = { viewModel: SwarmViewModel ->
            viewModel.start("s")
            viewModel.minimizePlayback()
            viewModel.backToDashboard()
        }
        val backToMusic = { viewModel: SwarmViewModel ->
            viewModel.restoreMinimizedPlayback()
            viewModel.stopPlayback()
        }
        val places = listOf(
            Place("the library", { serverGate.countDown() }) {
                assertEquals(emptyList<SwarmDevice>(), (it.state.value as UiState.Dashboard).devices)
            },
            Place("music over the dashboard", overDashboard, backToMusic),
            Place("music over the dashboard, long after connecting", {
                serviceStatus = 200
                serviceGate.countDown()
                serverGate.countDown()
                await("the library never connected") { held == "v1" }
                overDashboard(it)
                serviceStatus = status
            }, backToMusic),
            Place("the dashboard", { it.backToDashboard() }) { it.browseCatalog() },
        )
        for ((answer, reason) in listOf(403 to "removed", 401 to "demo ended")) places.forEach { place ->
            val label = "$reason, ${place.label}"
            saveSwarmSession(saved + song("s", "Song"))
            live = CatalogManifest("v1", saved + song("s", "Song"))
            status = answer
            serviceStatus = answer
            val viewModel = viewModel()
            awaitLibrary(viewModel)
            place.leave(viewModel)
            serviceGate.countDown()
            await("$label: never acted on") { io { AndroidConnectionStore(application).servers() }.isEmpty() }
            repeat(20) { idle(); Thread.sleep(10) }
            place.back(viewModel)
            repeat(20) { idle(); Thread.sleep(10) }
            assertEquals(label, emptyList<String>(), viewModel.titles().orEmpty())
            finish(viewModel)
        }
    }

    @Test
    fun `music from another server plays on when one no longer lists this TV`() {
        saveSwarmSession()
        io {
            AndroidLanConnectionStore(application).save(otherServer, "TV")
            AndroidCatalogCache(application).store(otherServer.asSwarmDevice().deviceId, otherLibrary)
        }
        serviceStatus = 403
        val viewModel = viewModel()
        awaitLibrary(viewModel)
        assertEquals(listOf("Alpha", "Bravo", "Charlie", "Other Song"), viewModel.titles())
        viewModel.start("o")
        viewModel.minimizePlayback()
        viewModel.backToDashboard()

        serviceGate.countDown()
        await("never acted on") { io { AndroidConnectionStore(application).servers() }.isEmpty() }
        repeat(20) { idle(); Thread.sleep(10) }
        assertEquals("Other Song", viewModel.minimizedPlayer.value?.title)
        viewModel.restoreMinimizedPlayback()
        viewModel.stopPlayback()
        assertEquals(listOf("Other Song"), viewModel.titles())
    }

    @Test
    fun `family mode applies to the first thing shown and to the live data after it`() {
        saveHomeNetworkSession()
        val song = song("s", "Blocked Song")
        val rated = saved.map { it.copy(rating = "PG") }
        io {
            AndroidCatalogCache(application).store(lanServer.asSwarmDevice().deviceId, CatalogManifest("v1", rated + song))
            AndroidKidModeStore(application).enable("1234", setOf(MediaKind.MOVIE), null, "PG", null)
        }
        val corrected = rated.map { if (it.entryKey == "c") it.copy(rating = "R") else it }
        live = CatalogManifest("v2", corrected + song + movie("d", "Delta").copy(rating = "PG"))
        val viewModel = viewModel()
        awaitLibrary(viewModel)
        assertEquals(listOf("Alpha", "Bravo", "Charlie"), viewModel.titles())
        show(viewModel)
        await("the saved movie never appeared") {
            compose.onAllNodes(hasTestTag(UatTestTags.CARD_MOVIE_PREFIX + "c")).fetchSemanticsNodes().isNotEmpty()
        }
        press(KeyEvent.KEYCODE_DPAD_RIGHT)
        card("b").assertIsFocused()
        serverGate.countDown()
        await("live data never arrived") { viewModel.titles()?.contains("Delta") == true }
        assertEquals(listOf("Alpha", "Bravo", "Delta"), viewModel.titles())
        compose.waitForIdle()
        card("b").assertIsFocused()
        card("c").assertDoesNotExist()
        card("d").assertExists()
    }

    @Test
    fun `a title family mode comes to block leaves whatever page or player had it`() {
        val family = listOf("Family")
        fun episode(key: String, show: String, season: Int, number: Int) = CatalogEntry(
            key, "fp-$key", MediaKind.EPISODE, key, size = 1, showTitle = show, season = season, episode = number,
            rating = "TV-PG", genres = family,
        )
        val before = listOf(movie("a", "Alpha"), movie("c", "Charlie")).map { it.copy(rating = "PG", genres = family) } +
            listOf(1, 2, 3).map { episode("kept-$it", "Kept", 1, it) } + episode("kept-21", "Kept", 2, 1) +
            episode("gone-1", "Gone", 1, 1) +
            song("s", "Song").copy(artist = "Artist", album = "Album", trackNumber = 1, genres = family)
        val corrected = before.map {
            when (it.entryKey) {
                "c" -> it.copy(rating = "R")
                "kept-2", "kept-21", "gone-1" -> it.copy(rating = "TV-MA")
                "s" -> it.copy(genres = listOf("Other"))
                else -> it
            }
        }
        fun SwarmViewModel.entry(key: String) = library()!!.entries.first { it.entry.entryKey == key }
        fun SwarmViewModel.show(name: String) = CatalogGrouping.browsableShows(library()!!.entries).first { it.show == name }
        fun SwarmViewModel.artist() = CatalogGrouping.groupTracksByArtistAlbum(library()!!.entries).single()
        fun describe(state: UiState): String = when (state) {
            is UiState.Catalog -> "library"
            is UiState.MovieShelf -> "grid of ${state.movies.map { it.entry.title }}"
            is UiState.MovieDetail -> "page of ${state.entry.entry.title}"
            is UiState.ArtistAlbums -> "page of ${state.artist.artist}"
            is UiState.ShowSeasons ->
                "page of ${state.show.show}, seasons ${state.show.seasons.map { it.season }}, in ${state.selectedSeason?.season}"
            is UiState.Player -> "playing ${state.entry.entry.title}, then ${state.nextEntry?.entry?.title}, " +
                "suggesting ${state.recommendations.map { it.entry.title }}"
            else -> "$state"
        }
        class Open(val label: String, val open: (SwarmViewModel) -> Unit, val left: String, val then: (SwarmViewModel) -> Unit = {})
        val answerPlay = { _: SwarmViewModel -> playGate.countDown() }
        listOf(
            Open("a movie page", { it.openMovieDetail(it.entry("c")) }, "library"),
            Open("a movie page opened from the grid", {
                it.openMovieShelf()
                it.openMovieDetail((it.state.value as UiState.MovieShelf).movies.first { movie -> movie.entry.entryKey == "c" })
            }, "grid of [Alpha]"),
            Open("a show blocked altogether", { it.openShowSeasons(it.show("Gone")) }, "library"),
            Open("a season blocked altogether", {
                val show = it.show("Kept")
                it.openShowSeasons(show)
                it.selectShowSeason(show.seasons.first { season -> season.season == 2 })
            }, "page of Kept, seasons [1], in null"),
            Open("an artist", { it.openArtistAlbums(it.artist()) }, "library"),
            Open("a movie playing", { it.start("c") }, "library"),
            Open("a movie being prepared", {
                playGate = CountDownLatch(1)
                it.play(it.entry("c"))
            }, "library", answerPlay),
            Open("the gap before a movie", {
                it.start("a")
                playGate = CountDownLatch(1)
                it.playPauseRecommendation(
                    (it.state.value as UiState.Player).recommendations.first { movie -> movie.entry.entryKey == "c" },
                )
            }, "library", answerPlay),
            Open("minimized music", { it.start("s"); it.minimizePlayback() }, "library"),
            Open("an episode with a blocked one next", { it.start("kept-1") }, "playing kept-1, then kept-3, suggesting [Alpha]"),
        ).forEach { case ->
            saveSwarmSession(before)
            io { AndroidKidModeStore(application).enable("1234", MediaKind.entries.toSet(), family.toSet(), "PG", "TV-PG") }
            live = CatalogManifest("v1", before)
            val viewModel = viewModel()
            awaitLibrary(viewModel)
            val stale = viewModel.entry("c")
            case.open(viewModel)

            live = CatalogManifest("v2", corrected)
            serverGate.countDown()
            serviceGate.countDown()
            await("${case.label}: live data never arrived") { held == "v2" }
            case.then(viewModel)
            await("${case.label}: still ${describe(viewModel.state.value)}") { describe(viewModel.state.value) == case.left }
            // A press can come from the page as it was a moment ago.
            viewModel.openMovieDetail(stale)
            viewModel.startBrowsePreview(stale)
            viewModel.play(stale)
            repeat(20) { idle(); Thread.sleep(5) }
            assertEquals(case.label, case.left, describe(viewModel.state.value))
            assertEquals(case.label, null, viewModel.minimizedPlayer.value ?: viewModel.browsePreview.value)
            finish(viewModel)
        }
    }

    @Test
    fun `family mode covers minimized music and the library behind it, whatever screen is up`() {
        val songs = listOf("s", "t").mapIndexed { index, key ->
            song(key, "Song $key").copy(artist = "Artist", album = "Album", trackNumber = index + 1)
        }
        val before = listOf("a" to "PG", "c" to "PG", "x" to "R").map { (key, rating) -> movie(key, key).copy(rating = rating) } + songs
        val corrected = before.map { if (it.entryKey == "c") it.copy(rating = "R") else it }
        val allowed = listOf("a", "c", "Song s", "Song t")
        fun behindMusic(viewModel: SwarmViewModel) =
            (viewModel.minimizedPlayer.value?.previous as? UiState.Catalog)?.entries?.map { it.entry.title }
        // Nothing is waited for once the rules are on: from then on nothing may show an older library.
        fun SwarmViewModel.turnOn(vararg kinds: MediaKind) {
            enableKidMode("1234", kinds.toSet(), null, "PG", null)
            await("family mode never came on") { kidModeSettings.value != null }
        }
        fun SwarmViewModel.turnOnBeforeNextSong() {
            playGate = CountDownLatch(1)
            playNext()
            turnOn(MediaKind.MOVIE, MediaKind.TRACK)
            playGate.countDown()
        }
        class Case(
            val label: String, val playing: String?, val library: List<String>?, val rulesFirst: Boolean = false,
            /** Play from the full music grid, and lose the artist page to a move on to another artist. */
            val fromGrid: Boolean = false,
            val act: (SwarmViewModel) -> Unit,
        )
        listOf(
            Case("rules that allow the music", "Song s", allowed) { it.turnOn(MediaKind.MOVIE, MediaKind.TRACK) },
            Case("rules that block the music", null, null) { it.turnOn(MediaKind.MOVIE) },
            // #853: the first rules close the artist page, leaving only the grid behind the stream.
            Case("rules tightened over music whose artist page was closed", "Other Song", listOf("a", "c", "Other Song"), fromGrid = true) {
                it.enableKidMode("1234", MediaKind.entries.toSet(), setOf("Family"), null, null)
                await("family mode never came on") { it.kidModeSettings.value != null }
                it.updateKidModeRules(MediaKind.entries.toSet(), setOf("Family"), "PG", null)
                await("the rating limit never counted") { it.kidModeSettings.value?.maxMovieRating == "PG" }
            },
            Case("rules between two songs", "Song t", allowed) {
                it.turnOnBeforeNextSong()
                await("the next song never started") { it.minimizedPlayer.value != null }
            },
            Case("rules before a song that cannot be played", null, allowed) {
                playRefused = true
                it.turnOnBeforeNextSong()
                await("the failure was never shown") { it.library()?.playbackError != null }
            },
            Case("a rating corrected after the library was left", "Song s", allowed - "c", rulesFirst = true) {
                libraryGate.countDown()
                await("still ${behindMusic(it)}") { behindMusic(it) == allowed - "c" }
            },
        ).forEach { case ->
            // The grid case adds a second artist, the only music its rules will keep, as one
            // song in place of "t" so that shuffle has one way to go.
            val saved = if (!case.fromGrid) before else before.filterNot { it.entryKey == "t" }.map {
                if (it.kind == MediaKind.MOVIE) it.copy(genres = listOf("Family")) else it
            } + song("o", "Other Song").copy(artist = "Other", album = "Album", trackNumber = 1, genres = listOf("Family"))
            saveHomeNetworkSession(saved)
            live = CatalogManifest("v1", saved)
            playRefused = false
            // The case before left its rules on.
            io { AndroidKidModeStore(application).disable() }
            if (case.rulesFirst) {
                io { AndroidKidModeStore(application).enable("1234", MediaKind.entries.toSet(), null, "PG", null) }
                libraryGate = CountDownLatch(1)
                live = CatalogManifest("v2", corrected)
            }
            val viewModel = viewModel()
            awaitLibrary(viewModel)
            if (!case.fromGrid) {
                viewModel.start("s")
            } else {
                viewModel.openArtistShelf()
                viewModel.openArtistAlbums((viewModel.state.value as UiState.ArtistShelf).artists.first { it.artist == "Artist" })
                serverGate.countDown()
                viewModel.play((viewModel.state.value as UiState.ArtistAlbums).artist.albums.single().tracks.first())
                await("s never played") { viewModel.playing("s") }
                // Shuffle all songs, the way on to another artist.
                repeat(2) { viewModel.toggleShuffle() }
                await("no song of another artist queued") {
                    (viewModel.state.value as? UiState.Player)?.nextEntry?.entry?.title == "Other Song"
                }
                viewModel.playNext()
                await("the other artist's song never played") {
                    (viewModel.state.value as? UiState.Player)?.title == "Other Song"
                }
            }
            viewModel.minimizePlayback()
            if (case.fromGrid) {
                viewModel.backFromArtistAlbums()
                viewModel.backFromArtistShelf()
            }
            viewModel.backToDashboard()
            viewModel.openSettings()
            assertTrue(case.label, viewModel.state.value is UiState.Settings)

            case.act(viewModel)
            assertEquals(case.label, case.playing, viewModel.minimizedPlayer.value?.title)
            viewModel.restoreMinimizedPlayback()
            viewModel.stopPlayback()
            if (case.fromGrid) viewModel.backFromArtistShelf()
            assertEquals(case.label, case.library, viewModel.titles())
            finish(viewModel)
        }
    }

    @Test
    fun `a title picked before the connection is ready plays once connected`() {
        saveSwarmSession()
        serverUp = false
        serverGate.countDown()
        val viewModel = viewModel()
        awaitLibrary(viewModel)

        compose.runOnUiThread { viewModel.play(viewModel.library()!!.entries.first()) }
        repeat(20) { idle(); Thread.sleep(10) }
        assertTrue("${viewModel.state.value}", viewModel.state.value is UiState.PreparingPlayback)

        serverUp = true
        serviceGate.countDown()
        await("it never played: ${viewModel.state.value}") { viewModel.state.value is UiState.Player }
        assertEquals("Alpha", (viewModel.state.value as UiState.Player).title)
    }
}
