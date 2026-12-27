package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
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
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.data.db.AppDatabase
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
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.token.InMemoryTokenStore
import app.swarm.tv.core.transport.PeerConnection
import app.swarm.tv.core.transport.PeerResponse
import java.io.ByteArrayInputStream
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #781, security: "Show the saved library as soon as it is read from the
 * TV, before any network request finishes." What a media server listed last is
 * now the first thing drawn at every start, so a library that can't be drawn
 * would stop the app opening even with that server switched off or gone, and
 * with it every other server and the page to remove it from. The real view
 * model, stores and library screen, with only the media server's wire faked.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class CraftedLibraryTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val proxy = PeerLoopbackProxy.start()
    private val server = LanServer("swarm", "Den", "192.168.1.2", 8544, 8545, "cd".repeat(32))

    /** What the media server lists; it can't be reached while this is null. */
    @Volatile private var listed: CatalogManifest? = null

    private fun mediaServer(library: CatalogManifest) = object : PeerConnection {
        override fun request(
            path: String, range: ByteRange?, ifNoneMatch: String?, playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?, like: LikeToggle?,
        ): PeerResponse {
            if (path.startsWith("/catalog/changes?")) Thread.sleep(50)
            val body = when (path) {
                "/catalog/thumbprint" -> SwarmJson.encodeToString(
                    CatalogThumbprint.serializer(), CatalogThumbprint(library.thumbprint, library.entries.size.toLong()),
                )
                "/catalog/manifest" -> SwarmJson.encodeToString(CatalogManifest.serializer(), library)
                else -> null
            }
            val status = if (body != null) 200 else if (path.startsWith("/catalog/changes?")) 204 else 404
            val bytes = body.orEmpty().toByteArray()
            return PeerResponse(PeerResponseHeader(status, bytes.size.toLong(), "application/json"), ByteArrayInputStream(bytes))
        }
    }

    @After
    fun stop() {
        proxy.close()
        closeDatabase()
    }

    /** The database is held for the life of the process, which tests share. */
    private fun closeDatabase() {
        val field = AppDatabase::class.java.getDeclaredField("instance").apply { isAccessible = true }
        (field.get(null) as AppDatabase?)?.close()
        field.set(null, null)
    }

    private fun startApp(): SwarmViewModel {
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
            InMemoryTokenStore(), "machine", "ab".repeat(32), certificate,
            KeyPairGenerator.getInstance("EC").generateKeyPair().private,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        // Replaced before startup gets past its first disk read.
        val connect = { _: SwarmDevice, _: X509Certificate, _: PrivateKey -> listed?.let(::mediaServer) }
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(proxy, AndroidCatalogCache(application), connect, { _: String -> }, null, 60_000L, 60_000L, 5_000L)
        ReflectionHelpers.setField(viewModel, "catalogSession", session)
        return viewModel
    }

    private fun pass() {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(20))
        Thread.sleep(5)
    }

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            pass()
        }
    }

    private fun close(viewModel: SwarmViewModel) {
        viewModel.viewModelScope.cancel()
        repeat(20) { pass() }
        closeDatabase()
    }

    private var onScreen by mutableStateOf<SwarmViewModel?>(null)

    private fun setLibraryScreen() = compose.setContent {
        val viewModel = onScreen ?: return@setContent
        key(viewModel) {
            val state by viewModel.state.collectAsState()
            (state as? UiState.Catalog)?.let { library ->
                CatalogScreen(
                    entries = library.entries, loading = library.loading, unreachable = library.unreachable,
                    playbackError = null, artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
                    onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
                    onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {},
                    onBack = {}, initialFocusMovieKey = null, initialFocusShowKey = null, initialFocusArtistKey = null,
                    isLiked = { false }, watchStates = emptyMap(), watchlistKeys = emptySet(), onPlay = {},
                    onPlayPaused = {}, preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
                )
            }
        }
    }

    private fun movie(key: String, fingerprint: String, title: String) =
        CatalogEntry(key, fingerprint, MediaKind.MOVIE, title, size = 1)

    @Test
    fun `the app opens with nothing to connect to whatever a server listed last`() {
        setLibraryScreen()
        val libraries = linkedMapOf(
            "ordinary titles" to listOf(movie("x", "f0", "A0"), movie("y", "f1", "A1"), movie("z", "f2", "A2")),
            // Merging renames the second "x" to "x-f2", which the first title already has.
            "titles whose keys clash" to listOf(movie("x-f2", "f1", "A1"), movie("x", "f0", "A0"), movie("x", "f2", "A2")),
        )
        val opened = libraries.mapValues { (_, titles) ->
            closeDatabase()
            runBlocking {
                AndroidLanConnectionStore(application).save(server, "TV")
                AndroidCatalogCache(application).remove(server.asSwarmDevice().deviceId)
            }
            // The server hands its library over once, and is never reachable again.
            listed = CatalogManifest("v1", titles)
            val before = startApp()
            await("the library was never fetched") {
                (before.state.value as? UiState.Catalog)?.entries?.size == titles.size
            }
            repeat(20) { pass() }
            close(before)
            listed = null

            val after = startApp()
            val result = runCatching {
                onScreen = after
                await("still on the loading screen") { after.state.value != UiState.Loading }
                // The page is prepared in the background, so wait until a card is really drawn.
                await("the saved library was never drawn") {
                    compose.onAllNodesWithText("A0", substring = true).fetchSemanticsNodes().isNotEmpty()
                }
                repeat(20) { pass(); compose.waitForIdle() }
            }
            onScreen = null
            close(after)
            result.exceptionOrNull()?.message?.substringBefore(". ") ?: "opened"
        }
        assertEquals(libraries.mapValues { "opened" }, opened)
    }
}
