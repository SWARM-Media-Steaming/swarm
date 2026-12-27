package app.swarm.tv.app

import android.app.Activity
import android.app.Application
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Bundle
import android.os.Looper
import android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
import androidx.activity.compose.setContent
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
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
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.ByteRange
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.ContentRange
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
import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.Key
import java.security.KeyPairGenerator
import java.security.KeyStoreSpi
import java.security.PrivateKey
import java.security.Provider
import java.security.Security
import java.security.cert.Certificate
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import java.util.Collections
import java.util.Date
import java.util.Enumeration
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ActivityController
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.annotation.RealObject
import org.robolectric.shadow.api.Shadow
import org.robolectric.shadows.AudioDeviceInfoBuilder
import org.robolectric.shadows.ShadowChoreographer
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #692 through the real app: MainActivity with its real view model and
 * players, talking to a fake media server that can hold a stream request open
 * or forget a stream. HDMI events are simulated.
 */
@RunWith(RobolectricTestRunner::class)
@Config(
    sdk = [34],
    application = Application::class,
    qualifiers = "w960dp-h540dp-land-xhdpi",
    shadows = [RecordingExoPlayerBuilder::class],
)
abstract class HdmiAppHarness {
    protected val application = ApplicationProvider.getApplicationContext<Application>()
    protected val audio = shadowOf(application.getSystemService(AudioManager::class.java))
    protected val hdmi = AudioDeviceInfoBuilder.newBuilder().setType(AudioDeviceInfo.TYPE_HDMI).build().also {
        ReflectionHelpers.setField(ReflectionHelpers.getField<Any>(it, "mPort"), "mRole", 2) // ROLE_SINK
    }
    protected val server = FakeMediaServer()
    private val proxy = PeerLoopbackProxy.start()
    protected lateinit var activity: ActivityController<MainActivity>
    protected lateinit var viewModel: SwarmViewModel

    private fun entry(key: String, kind: MediaKind, number: Int) = MergedEntry(
        fingerprint = key,
        sources = listOf(SERVER_ID),
        entry = CatalogEntry(
            entryKey = key,
            fingerprint = key,
            kind = kind,
            title = key,
            size = 1,
            durationSecs = MEDIA_SECS.toDouble(),
            artist = "Artist".takeIf { kind == MediaKind.TRACK },
            album = "Album".takeIf { kind == MediaKind.TRACK },
            trackNumber = number.takeIf { kind == MediaKind.TRACK },
            showTitle = "Show".takeIf { kind == MediaKind.EPISODE },
            season = 1.takeIf { kind == MediaKind.EPISODE },
            episode = number.takeIf { kind == MediaKind.EPISODE },
        ),
    )
    protected val songs = listOf(entry("song1", MediaKind.TRACK, 1), entry("song2", MediaKind.TRACK, 2))
    protected val episodes = listOf(entry("episode1", MediaKind.EPISODE, 1), entry("episode2", MediaKind.EPISODE, 2))

    @Before
    fun openTheLibrary() {
        // One frame per 16 ms; otherwise an endless animation never goes idle.
        ShadowChoreographer.setPaused(true)
        ShadowChoreographer.setFrameDelay(Duration.ofMillis(16))
        Security.addProvider(FakeAndroidKeyStore())
        RecordingExoPlayerBuilder.players.clear()
        audio.setOutputDevices(listOf(hdmi))
        val identity = FakeAndroidKeyStore.certificate
        viewModel = SwarmViewModel(
            InMemoryTokenStore(), "machine", "ab".repeat(32), identity, FakeAndroidKeyStore.privateKey,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        pumpUntil("the app never finished starting") { viewModel.state.value !is UiState.Loading }
        // Everything below the view model is real except the network.
        val connect = { _: SwarmDevice, _: X509Certificate, _: PrivateKey -> server }
        // The fake server holds requests until the test releases them. Advancing
        // Robolectric's clock by three minutes must not time out a pending preload.
        val preparationTimeoutMs = Duration.ofHours(1).toMillis()
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(
                proxy, null, connect, { _: String -> }, null,
                preparationTimeoutMs, preparationTimeoutMs, 5_000L,
            )
        ReflectionHelpers.setField(viewModel, "catalogSession", session)
        ReflectionHelpers.getField<MutableStateFlow<UiState>>(viewModel, "_state").value = UiState.Catalog(
            devices = listOf(SwarmDevice(SERVER_ID, "Server", DeviceType.SERVER, "cd".repeat(32), online = true)),
            entries = songs + episodes,
            loading = false,
        )

        // The activity picks up this view model instead of building one.
        application.registerActivityLifecycleCallbacks(object : Application.ActivityLifecycleCallbacks {
            override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {
                (activity as? MainActivity)?.viewModelStore?.put(
                    "androidx.lifecycle.ViewModelProvider.DefaultKey:${SwarmViewModel::class.java.canonicalName}",
                    viewModel,
                )
            }
            override fun onActivityStarted(activity: Activity) = Unit
            override fun onActivityResumed(activity: Activity) = Unit
            override fun onActivityPaused(activity: Activity) = Unit
            override fun onActivityStopped(activity: Activity) = Unit
            override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit
            override fun onActivityDestroyed(activity: Activity) = Unit
        })
        activity = Robolectric.buildActivity(MainActivity::class.java).setup()
        pump(1_000)
    }

    @After
    fun close() {
        server.releaseAll()
        runCatching { activity.pause().stop().destroy() }
        proxy.close()
        Security.removeProvider(FakeAndroidKeyStore.NAME)
    }

    protected fun pump(millis: Long) {
        repeat((millis / 50).toInt()) {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(50))
            Thread.sleep(2)
        }
    }

    protected fun dump() = "state=${viewModel.state.value.javaClass.simpleName} ${(viewModel.state.value as? UiState.Player)?.sessionId} mini=${viewModel.minimizedPlayer.value?.sessionId} " +
        "preview=${viewModel.browsePreview.value} req=${server.requests} players=" +
        RecordingExoPlayerBuilder.players.map { "rel=${it.isReleased} pwr=${it.playWhenReady} st=${it.playbackState} pos=${it.currentPosition} err=${it.playerError?.cause}" }

    protected fun pumpUntil(failure: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            if (System.nanoTime() > deadline) throw AssertionError(failure + "\n" + (if (::viewModel.isInitialized) dump() else ""))
            pump(50)
        }
    }

    /** Players that exist and would be producing sound or picture right now. */
    protected fun running() = RecordingExoPlayerBuilder.players.filter { !it.isReleased && it.playWhenReady }
    protected fun livePlayer() = RecordingExoPlayerBuilder.players.lastOrNull { !it.isReleased }

    protected fun start(entry: MergedEntry): ExoPlayer {
        viewModel.play(entry)
        pumpUntil("${entry.fingerprint} never started") {
            RecordingExoPlayerBuilder.players.any { !it.isReleased && it.playWhenReady && it.playbackState == Player.STATE_READY }
        }
        return livePlayer()!!
    }

    protected fun unplug() {
        audio.removeOutputDevice(hdmi, true)
        pump(HDMI_REMOVAL_SETTLE_MS + 500)
    }

    protected fun unplugDuringRequest(key: String) {
        pumpUntil("$key was never requested") { "/play/$key" in server.requests }
        unplug()
        server.release(key)
    }

    protected fun plug() {
        audio.addOutputDevice(hdmi, true)
        pump(1_000)
    }

    protected fun assertNothingRuns(message: String) =
        assertEquals(message, emptyList<String?>(), running().map { it.currentMediaItem?.mediaId })

    protected companion object {
        const val SERVER_ID = "server"
        const val MEDIA_SECS = 36_000
    }

    /** Serves ten hours of silent PCM for every title. */
    class FakeMediaServer : PeerConnection {
        val requests = CopyOnWriteArrayList<String>()
        val answered = CopyOnWriteArrayList<String>()
        private val sessions = AtomicInteger()
        private val issued = CopyOnWriteArrayList<String>()
        private val held = Collections.synchronizedSet(mutableSetOf<String>())
        private val expired = Collections.synchronizedSet(mutableSetOf<String>())

        fun hold(key: String) { held += key }
        fun release(key: String) = synchronized(held) { held -= key; (held as Object).notifyAll() }
        fun releaseAll() = synchronized(held) { held.clear(); (held as Object).notifyAll() }

        /** Forgets every stream handed out so far, as an idle server does. */
        fun expireAll() { expired += issued }

        override fun request(
            path: String,
            range: ByteRange?,
            ifNoneMatch: String?,
            playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?,
            like: LikeToggle?,
        ): PeerResponse {
            requests += path
            return when {
                path.startsWith("/play/") -> {
                    val key = path.removePrefix("/play/")
                    synchronized(held) { while (key in held) (held as Object).wait() }
                    answered += key
                    val id = "$key-${sessions.incrementAndGet()}".also { issued += it }
                    json(SwarmJson.encodeToString(PlaybackPlan.serializer(), PlaybackPlan(PlaybackMode.DIRECT, "/stream/$id", 4_000_000, id)))
                }
                path.startsWith("/stream/") -> {
                    val id = path.removePrefix("/stream/")
                    if (id in expired) return PeerResponse(PeerResponseHeader(404, 0), ByteArrayInputStream(ByteArray(0)))
                    val from = (range as? ByteRange.FromTo)?.start ?: 0L
                    PeerResponse(
                        PeerResponseHeader(
                            status = if (range == null) 200 else 206,
                            len = WAV_BYTES - from,
                            contentType = "audio/wav",
                            contentRange = range?.let { ContentRange(from, WAV_BYTES - 1, WAV_BYTES) },
                        ),
                        Wav(from) { id in expired },
                    )
                }
                path.startsWith("/stop") || path.startsWith("/play") -> json("{}")
                else -> PeerResponse(PeerResponseHeader(404, 0), ByteArrayInputStream(ByteArray(0)))
            }
        }

        private fun json(body: String) = body.toByteArray().let {
            PeerResponse(PeerResponseHeader(200, it.size.toLong(), "application/json"), ByteArrayInputStream(it))
        }

        private class Wav(private var at: Long, private val gone: () -> Boolean) : InputStream() {
            override fun read(): Int = if (at >= WAV_BYTES) -1 else (if (at < 44) HEADER[at.toInt()].toInt() and 0xff else 0).also { at++ }
            override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
                if (gone()) throw IOException("stream expired")
                return super.read(buffer, offset, length)
            }
        }

        private companion object {
            const val DATA_BYTES = MEDIA_SECS * 16_000
            const val WAV_BYTES = DATA_BYTES + 44L
            val HEADER: ByteArray = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
                .put("RIFF".toByteArray()).putInt(DATA_BYTES + 36).put("WAVEfmt ".toByteArray())
                .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
                .put("data".toByteArray()).putInt(DATA_BYTES).array()
        }
    }
}

/** "When HDMI comes back, **stay paused**. Playback starts again only when the viewer presses play"; "songs (including the mini player)" */
class HdmiPendingSongTest : HdmiAppHarness() {
    @Test
    fun `mini player - the next song being fetched when HDMI goes away does not start`() {
        val song = start(songs[0])
        viewModel.minimizePlayback()
        pump(200)
        server.hold("song2")
        song.seekTo(song.duration - 500)
        pumpUntil("song1 never ended") { viewModel.minimizedPlayer.value == null }

        unplugDuringRequest("song2")
        pumpUntil("song2 was never served") { "song2" in server.answered }
        pump(5_000)
        assertNothingRuns("a song started with the TV gone")
        plug()
        assertNothingRuns("a song started when the TV came back")
    }
}

/** "When HDMI comes back, **stay paused**. Playback starts again only when the viewer presses play" */
class HdmiPendingEpisodeTest : HdmiAppHarness() {
    @Test
    fun `next episode still being fetched when HDMI goes away does not start`() {
        val episode = start(episodes[0])
        server.hold("episode2")
        episode.seekTo(episode.duration - 500)
        pumpUntil("episode1 never ended") { episode.playbackState == Player.STATE_ENDED }
        pump(10_000) // the Up next countdown runs out and waits for the stream
        assertEquals("episode1", (viewModel.state.value as UiState.Player).fingerprint)

        unplugDuringRequest("episode2")
        pumpUntil("episode2 was never served") { "episode2" in server.answered }
        pump(5_000)
        assertNothingRuns("an episode started with the TV gone")
    }
}

/** "Playback starts again only when the viewer presses play" */
class HdmiAppUpNextTest : HdmiAppHarness() {
    @Test
    fun `up next countdown stops when HDMI goes away`() {
        val episode = start(episodes[0])
        episode.seekTo(episode.duration - 500)
        pumpUntil("episode1 never ended") { episode.playbackState == Player.STATE_ENDED }
        pump(2_000)
        unplug()
        pump(180_000)
        assertNothingRuns("an episode started with the TV gone")
        assertEquals("episode1", (viewModel.state.value as UiState.Player).fingerprint)
    }
}

/** "Playback starts again only when the viewer presses play" */
class HdmiAppFirstStreamTest : HdmiAppHarness() {
    @Test
    fun `stream first being fetched when HDMI goes away opens paused`() {
        for (entry in listOf(songs[0], episodes[0])) {
            server.hold(entry.fingerprint)
            viewModel.play(entry)
            unplugDuringRequest(entry.fingerprint)
            plug()
            pump(3_000)
            assertNothingRuns(entry.fingerprint)
            viewModel.resumeFromPreparingPlayback()
            pumpUntil("${entry.fingerprint} did not resume") { running().size == 1 }
            viewModel.stopPlayback()
            plug()
        }
    }
}

/** "The viewer can resume from the same position after at least three minutes." */
class HdmiAppThreeMinuteWaitTest : HdmiAppHarness() {
    @Test
    fun `stays paused for three minutes then resumes in place after the stream expired`() {
        data class Case(val label: String, val entry: MergedEntry, val mini: Boolean)
        for (case in listOf(
            Case("song", songs[0], false), Case("mini player song", songs[0], true), Case("episode", episodes[0], false),
        )) {
            val first = start(case.entry)
            if (case.mini) viewModel.minimizePlayback()
            first.seekTo(100_000)
            unplug()
            val pausedAt = first.currentPosition
            assertNothingRuns(case.label)
            // The fake sound card drains far faster than real time, so the save just before the pause can be behind it.
            assertEquals(case.label, pausedAt / 1000.0, viewModel.watchStates.value.getValue(case.entry.fingerprint).positionSecs, pausedAt / 1000.0 - 99)
            plug()
            pump(180_000)
            assertNothingRuns(case.label)
            assertEquals(case.label, pausedAt, first.currentPosition)
            // "Once paused, the screen may go to sleep as it does for any paused title."
            if (case.entry in songs) assertEquals(case.label, 0, activity.get().window.attributes.flags and FLAG_KEEP_SCREEN_ON)

            server.expireAll()
            first.play()
            // Asks the server for the stream again from where it is, as the next segment would.
            first.stop()
            first.prepare()
            pumpUntil("${case.label} did not recover") {
                livePlayer() !== first && livePlayer()?.playbackState == Player.STATE_READY && livePlayer()?.playWhenReady == true
            }
            assertTrue("${case.label} started over: ${livePlayer()?.currentPosition} < $pausedAt", livePlayer()!!.currentPosition >= pausedAt)
            if (case.mini) viewModel.stopMinimizedPlayback() else viewModel.stopPlayback()
            pump(500)
        }
    }
}

/** "If the stream has expired while waiting, pressing play resumes from the saved position using the existing recovery." */
class HdmiAppExpiredStreamTest : HdmiAppHarness() {
    @Test
    fun `stream that expires while waiting is replaced without playing`() {
        for (entry in listOf(songs[0], episodes[0])) {
            val first = start(entry)
            unplug()
            server.expireAll()
            // The fake sound card drains far faster than real time, so how much is already
            // buffered varies; only a seek beyond it is sure to ask the server again.
            val target = first.bufferedPosition + 600_000
            first.seekTo(target)
            pumpUntil("${entry.fingerprint} did not recover") { livePlayer() !== first && livePlayer()?.playbackState == Player.STATE_READY }
            pump(1_000)
            assertNothingRuns(entry.fingerprint)
            assertEquals(target, livePlayer()!!.currentPosition)
            livePlayer()!!.play()
            pump(500)
            assertEquals(1, running().size)
            viewModel.stopPlayback()
            plug()
        }
    }
}

/** "When HDMI comes back, **stay paused**." */
class HdmiAppSongUnderPreviewTest : HdmiAppHarness() {
    @Test
    fun `song paused for a preview is not restarted when the preview ends without HDMI`() {
        start(songs[0])
        viewModel.minimizePlayback()
        pump(200)
        viewModel.startBrowsePreview(episodes[0])
        pumpUntil("the preview never paused the song") { viewModel.browsePreview.value != null && running().isEmpty() }
        unplug()
        viewModel.finishBrowsePreview(viewModel.browsePreview.value!!.sessionId)
        plug()
        assertNothingRuns("song " + dump())
    }
}

/** "This applies to ... hover previews. A preview may simply stop." */
class HdmiAppPreviewTest : HdmiAppHarness() {
    @Test
    fun `hover preview ends when HDMI goes away`() {
        val finished = mutableListOf<String>()
        // Real audio: a preview starts only once it knows the stream has sound (#691).
        val data = 600 * 16_000
        val wav = File(application.cacheDir, "preview.wav").apply {
            writeBytes(
                ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
                    .put("RIFF".toByteArray()).putInt(data + 36).put("WAVEfmt ".toByteArray())
                    .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
                    .put("data".toByteArray()).putInt(data).array(),
            )
        }
        val host = Robolectric.buildActivity(androidx.activity.ComponentActivity::class.java).setup()
        host.get().setContent {
            app.swarm.tv.app.ui.screens.BrowsePreviewPlayer(
                app.swarm.tv.app.data.BrowsePreview("k", wav.toURI().toString(), 1_000_000, 0, SERVER_ID, "preview"),
                shouldPlay = true, onFinished = { finished += it },
            )
        }
        pumpUntil("the preview never started") { running().size == 1 }
        audio.removeOutputDevice(hdmi, true)
        pump(1_600)
        assertNothingRuns("preview")
        assertEquals(listOf("preview"), finished)
        host.pause().stop().destroy()
    }
}

/** "Register it only while needed and always unregister it." */
class HdmiAppListenerTest : HdmiAppHarness() {
    @Test
    fun `system callback is registered only while something plays`() {
        fun callbacks() = ReflectionHelpers.getField<Collection<*>>(audio, "audioDeviceCallbacks").size
        val idle = callbacks()
        start(songs[0])
        assertTrue(callbacks() > idle)
        viewModel.stopPlayback()
        pump(500)
        assertEquals(idle, callbacks())
    }
}

/** Keeps every player the app builds, so a test can see what is running. */
@Implements(ExoPlayer.Builder::class)
class RecordingExoPlayerBuilder {
    @RealObject
    private lateinit var real: ExoPlayer.Builder

    @Implementation
    fun build(): ExoPlayer =
        Shadow.directlyOn<ExoPlayer, ExoPlayer.Builder>(real, ExoPlayer.Builder::class.java, "build").also { players += it }

    companion object {
        val players = CopyOnWriteArrayList<ExoPlayer>()
    }
}

/** The JVM has no AndroidKeyStore; MainActivity reads this device's identity from it. */
class FakeAndroidKeyStore : Provider(NAME, 1.0, "test") {
    init {
        put("KeyStore.$NAME", Spi::class.java.name)
    }

    class Spi : KeyStoreSpi() {
        override fun engineGetKey(alias: String, password: CharArray?): Key = privateKey
        override fun engineGetCertificateChain(alias: String): Array<Certificate> = arrayOf(certificate)
        override fun engineGetCertificate(alias: String): Certificate = certificate
        override fun engineGetCreationDate(alias: String) = Date(0)
        override fun engineSetKeyEntry(alias: String, key: Key, password: CharArray?, chain: Array<out Certificate>?) = Unit
        override fun engineSetKeyEntry(alias: String, key: ByteArray, chain: Array<out Certificate>?) = Unit
        override fun engineSetCertificateEntry(alias: String, cert: Certificate) = Unit
        override fun engineDeleteEntry(alias: String) = Unit
        override fun engineAliases(): Enumeration<String> = Collections.enumeration(listOf("swarm"))
        override fun engineContainsAlias(alias: String) = true
        override fun engineSize() = 1
        override fun engineIsKeyEntry(alias: String) = true
        override fun engineIsCertificateEntry(alias: String) = false
        override fun engineGetCertificateAlias(cert: Certificate) = "swarm"
        override fun engineStore(stream: OutputStream?, password: CharArray?) = Unit
        override fun engineLoad(stream: InputStream?, password: CharArray?) = Unit
    }

    companion object {
        const val NAME = "AndroidKeyStore"
        val privateKey: PrivateKey by lazy { KeyPairGenerator.getInstance("EC").generateKeyPair().private }

        /** Self-signed, public half only; the fake server never checks it. */
        val certificate: X509Certificate by lazy {
            CertificateFactory.getInstance("X.509").generateCertificate(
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
        }
    }
}
