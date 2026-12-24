package app.swarm.tv.app

import android.app.Application
import android.content.Intent
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.PlayerView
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
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.ByteRange
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PeerResponseHeader
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.PlaybackPlan
import app.swarm.tv.core.peer.PlaybackPreferences
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.token.InMemoryTokenStore
import app.swarm.tv.core.transport.PeerConnection
import app.swarm.tv.core.transport.PeerResponse
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.AudioDeviceInfoBuilder
import org.robolectric.util.ReflectionHelpers
import java.io.ByteArrayInputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch

/**
 * Issue #692: unplugging HDMI (or the TV switching input or turning off)
 * pauses playback, and it stays paused. Simulated audio device events drive
 * the real video player screen, the call the song players share, and the real
 * view model while a stream is still being fetched.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class HdmiDisconnectPauseTest {
    @get:Rule
    val compose = createComposeRule()

    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val audio = shadowOf(application.getSystemService(AudioManager::class.java))

    /** An output, like a real one: the builder leaves the port's role unset. */
    private fun device(type: Int) = AudioDeviceInfoBuilder.newBuilder().setType(type).build().also {
        ReflectionHelpers.setField(ReflectionHelpers.getField<Any>(it, "mPort"), "mRole", 2) // ROLE_SINK
        check(it.isSink)
    }
    private val hdmi = device(AudioDeviceInfo.TYPE_HDMI)

    private fun plug(device: AudioDeviceInfo) = audio.addOutputDevice(device, true)
    private fun unplug(device: AudioDeviceInfo) = audio.removeOutputDevice(device, true)

    private fun idle(millis: Long = HDMI_REMOVAL_SETTLE_MS + 500) {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(millis))
        compose.mainClock.advanceTimeBy(millis) // delays inside the UI, such as a countdown
        compose.waitForIdle()
    }

    /** A song's player: the hoisted music player and mini player use exactly this call. */
    private fun song(shown: () -> Boolean = { true }, onSave: (Long) -> Unit = {}): () -> ExoPlayer {
        lateinit var player: ExoPlayer
        compose.setContent {
            if (shown()) {
                val context = LocalContext.current
                player = androidx.compose.runtime.remember {
                    ExoPlayer.Builder(context).build().apply { playWhenReady = true }
                }
                PausePlayerWhenAppBackgrounded(player, onBackgrounded = { onSave(player.currentPosition) })
            }
        }
        compose.waitForIdle()
        return { player }
    }

    private fun findPlayerView(view: View): PlayerView? = view as? PlayerView
        ?: (view as? ViewGroup)?.let { group ->
            (0 until group.childCount).firstNotNullOfOrNull { findPlayerView(group.getChildAt(it)) }
        }

    private fun video(
        url: String = "http://127.0.0.1:1/movie.mp4",
        resumePositionSecs: Double = 90.0,
        hasNext: Boolean = false,
        onContinue: () -> Unit = {},
        onHold: () -> Unit = {},
        onSave: (Double) -> Unit = {},
    ): () -> Player {
        lateinit var root: View
        compose.setContent {
            root = LocalView.current
            PlayerScreen(
                sessionId = "session",
                url = url,
                title = "Movie",
                playbackMode = PlaybackMode.DIRECT,
                resumePositionSecs = resumePositionSecs,
                positionOffsetSecs = 0.0,
                mediaDurationSecs = 600.0,
                maxBitrate = 4_000_000L,
                subtitles = emptyList(),
                entry = entry("movie", MediaKind.MOVIE),
                recommendations = emptyList(),
                artworkUrl = { null },
                hasNext = hasNext,
                nextTitle = null,
                nextArtworkUrl = null,
                preloadedNext = null,
                onBack = {},
                onPositionUpdate = { position, _ -> onSave(position) },
                onContinue = onContinue,
                onPlayRecommendation = {},
                onPreloadNext = {},
                onSeekOutsideBuffer = { _, _ -> },
                onPlaybackSessionExpired = { _, _ -> },
                onServerOffline = {},
                onPlaybackRuntimeError = { _, _ -> },
                onPlaybackBuffering = {},
                onPlaybackQualityReduced = {},
                onReportProblem = { _, _ -> },
                onHoldPendingPlayback = onHold,
            )
        }
        compose.waitForIdle()
        return { findPlayerView(root)!!.player!! }
    }

    private fun entry(key: String, kind: MediaKind, number: Int = 1) = MergedEntry(
        fingerprint = key,
        sources = listOf("server"),
        entry = CatalogEntry(
            entryKey = key,
            fingerprint = key,
            kind = kind,
            title = key,
            size = 1,
            artist = "Artist".takeIf { kind == MediaKind.TRACK },
            album = "Album".takeIf { kind == MediaKind.TRACK },
            trackNumber = number.takeIf { kind == MediaKind.TRACK },
        ),
    )

    /** Runs the app until [condition] holds; loading happens on real threads. */
    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            idle(50)
            Thread.sleep(5)
        }
    }

    @Test
    fun `removing HDMI pauses a video at its position until play is pressed`() {
        plug(hdmi)
        val saved = mutableListOf<Double>()
        val player = video(onSave = { saved += it })()
        assertTrue(player.playWhenReady)

        unplug(hdmi)
        idle()
        assertFalse(player.playWhenReady)
        assertEquals(90.0, saved.last(), 1.0)

        plug(hdmi)
        idle(3 * 60_000L)
        assertFalse("reconnecting must not resume", player.playWhenReady)

        compose.runOnUiThread { player.play() }
        assertTrue(player.playWhenReady)
        assertEquals(90_000L, player.currentPosition)
    }

    @Test
    fun `a video resumes at exactly the millisecond it was saved at`() {
        // 513.122 s multiplies back to just under 513122 ms in floating point.
        val player = video(resumePositionSecs = 513_122 / 1000.0)()
        assertEquals(513_122L, player.currentPosition)
    }

    @Test
    fun `removing HDMI pauses a song and saves its place, and it stays paused`() {
        plug(hdmi)
        val saved = mutableListOf<Long>()
        val player = song(onSave = { saved += it })
        compose.runOnUiThread { player().seekTo(42_000L) }

        unplug(hdmi)
        idle()
        assertFalse(player().playWhenReady)
        assertEquals(listOf(42_000L), saved)

        plug(hdmi)
        idle()
        assertFalse(player().playWhenReady)
        assertEquals(42_000L, player().currentPosition)
    }

    @Test
    fun `only a lasting HDMI removal pauses`() {
        val bluetooth = device(AudioDeviceInfo.TYPE_BLUETOOTH_A2DP)
        val speaker = device(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
        val soundbar = device(AudioDeviceInfo.TYPE_HDMI_ARC)
        // A TV with Fire TV built in: no HDMI output, ever.
        audio.setOutputDevices(listOf(speaker, soundbar))
        val player = song()
        val events = listOf<Pair<String, () -> Unit>>(
            "Bluetooth added and removed" to { plug(bluetooth); unplug(bluetooth) },
            "ARC soundbar removed" to { unplug(soundbar) },
            "speaker removed" to { unplug(speaker) },
            "first HDMI device list" to { plug(hdmi) },
            "repeated HDMI state broadcast" to {
                repeat(2) {
                    application.sendBroadcast(
                        Intent(AudioManager.ACTION_HDMI_AUDIO_PLUG).putExtra(AudioManager.EXTRA_AUDIO_PLUG_STATE, 1),
                    )
                }
            },
            "format change: quick remove and add" to { unplug(hdmi); idle(200); plug(hdmi) },
        )
        for ((label, event) in events) {
            event()
            idle()
            assertTrue(label, player().playWhenReady)
        }
    }

    @Test
    fun `up next does not start the next episode once HDMI is removed`() {
        plug(hdmi)
        // One second of silence, so the episode really ends.
        val data = 16_000
        val wav = File(application.cacheDir, "episode.wav").apply {
            writeBytes(
                ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
                    .put("RIFF".toByteArray()).putInt(data + 36).put("WAVEfmt ".toByteArray())
                    .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
                    .put("data".toByteArray()).putInt(data).array(),
            )
        }
        var continued = 0
        var held = 0
        val player = video(
            url = wav.toURI().toString(),
            resumePositionSecs = 0.0,
            hasNext = true,
            onContinue = { continued++ },
            onHold = { held++ },
        )
        await("the episode never ended") { player().playbackState == Player.STATE_ENDED }
        // The countdown runs out; the next episode's stream is still on its way.
        await("the countdown never finished") { continued == 1 }

        unplug(hdmi)
        idle()
        plug(hdmi)
        idle(3 * 60_000L)

        assertEquals("the queued episode must be held", 1, held)
        assertEquals("nothing may start by itself", 1, continued)
        compose.onNodeWithTag(UatTestTags.CONTINUE_PLAY_NOW_BUTTON).assertExists()
    }

    @Test
    fun `anything still being fetched when HDMI is removed does not start`() {
        plug(hdmi)
        val server = HeldServer()
        val proxy = PeerLoopbackProxy.start()
        val viewModel = viewModel(proxy, server, listOf(entry("song1", MediaKind.TRACK, 1), entry("song2", MediaKind.TRACK, 2), entry("movie", MediaKind.MOVIE)))
        try {
            compose.setContent { HoldPendingPlaybackOnHdmiRemoval(viewModel) }
            fun whileFetching(key: String, request: () -> Unit) {
                server.hold(key)
                compose.runOnUiThread(request)
                await("$key was never requested") { "/play/$key" in server.requests }
                idle()
                unplug(hdmi)
                idle()
                server.release(key)
                await("$key never finished") { !viewModel.playbackPending.value }
                plug(hdmi)
                idle()
            }

            compose.runOnUiThread { viewModel.play(entry("song1", MediaKind.TRACK, 1)) }
            await("song1 never started") { viewModel.state.value is UiState.Player }
            compose.runOnUiThread { viewModel.minimizePlayback() }
            whileFetching("song2") { viewModel.playNext() }
            assertEquals("mini player: next song", true, viewModel.minimizedPlayer.value?.startPaused)

            compose.runOnUiThread { viewModel.stopMinimizedPlayback() }
            whileFetching("movie") { viewModel.startBrowsePreview(entry("movie", MediaKind.MOVIE)) }
            assertNull("hover preview", viewModel.browsePreview.value)
        } finally {
            server.releaseAll()
            proxy.close()
        }
    }

    /** The real view model, with only the media server's side of the wire faked. */
    private fun viewModel(proxy: PeerLoopbackProxy, server: PeerConnection, entries: List<MergedEntry>): SwarmViewModel {
        // Self-signed, public half only; the fake server never checks it.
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
        val key = KeyPairGenerator.getInstance("EC").generateKeyPair().private
        val viewModel = SwarmViewModel(
            InMemoryTokenStore(), "machine", "ab".repeat(32), certificate, key,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        await("the app never finished starting") { viewModel.state.value !is UiState.Loading }
        // CatalogSession's injectable connector is internal to :core.
        val connect = { _: SwarmDevice, _: X509Certificate, _: PrivateKey -> server }
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(proxy, null, connect, { _: String -> }, null, 60_000L, 60_000L, 5_000L)
        ReflectionHelpers.setField(viewModel, "catalogSession", session)
        ReflectionHelpers.getField<MutableStateFlow<UiState>>(viewModel, "_state").value = UiState.Catalog(
            devices = listOf(SwarmDevice("server", "Server", DeviceType.SERVER, "cd".repeat(32), online = true)),
            entries = entries,
            loading = false,
        )
        return viewModel
    }

    /** Answers stream requests, holding back the ones a test names. */
    private class HeldServer : PeerConnection {
        val requests = CopyOnWriteArrayList<String>()
        private val held = ConcurrentHashMap<String, CountDownLatch>()

        fun hold(key: String) { held[key] = CountDownLatch(1) }
        fun release(key: String) { held.remove(key)?.countDown() }
        fun releaseAll() = held.keys.toList().forEach(::release)

        override fun request(
            path: String,
            range: ByteRange?,
            ifNoneMatch: String?,
            playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?,
            like: LikeToggle?,
        ): PeerResponse {
            requests += path
            val key = path.removePrefix("/play/")
            val body = if (path.startsWith("/play/")) {
                held[key]?.await()
                SwarmJson.encodeToString(PlaybackPlan.serializer(), PlaybackPlan(PlaybackMode.DIRECT, "/stream/$key", 4_000_000, key))
            } else {
                "{}"
            }.toByteArray()
            return PeerResponse(PeerResponseHeader(200, body.size.toLong(), "application/json"), ByteArrayInputStream(body))
        }
    }

    @Test
    fun `a preview pauses a song that is still buffering, and it resumes afterwards`() {
        var preview by mutableStateOf<String?>(null)
        var paused by mutableStateOf(false)
        lateinit var player: ExoPlayer
        compose.setContent {
            val context = LocalContext.current
            // No media yet: set to play, but not producing any sound.
            player = androidx.compose.runtime.remember {
                ExoPlayer.Builder(context).build().apply { playWhenReady = true }
            }
            PauseMusicForPreview(player, preview, paused) { paused = it }
        }
        compose.waitForIdle()
        assertFalse(player.isPlaying)

        compose.runOnUiThread { preview = "preview" }
        compose.waitForIdle()
        assertFalse(player.playWhenReady)

        compose.runOnUiThread { preview = null }
        compose.waitForIdle()
        assertTrue(player.playWhenReady)
    }

    @Test
    fun `a closed player stops listening`() {
        plug(hdmi)
        var shown by mutableStateOf(true)
        var saves = 0
        song(shown = { shown }, onSave = { saves++ })

        compose.runOnUiThread { shown = false }
        idle()
        unplug(hdmi)
        idle()
        assertEquals(0, saves)
    }
}
