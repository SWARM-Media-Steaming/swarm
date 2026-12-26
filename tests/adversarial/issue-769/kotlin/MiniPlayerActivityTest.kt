package app.swarm.tv.app

import android.app.Activity
import android.app.Application
import android.content.pm.ApplicationInfo
import android.os.Bundle
import android.os.Looper
import android.view.KeyEvent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performSemanticsAction
import androidx.lifecycle.ViewModelStoreOwner
import androidx.media3.session.MediaController
import androidx.test.core.app.ActivityScenario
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
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.token.InMemoryTokenStore
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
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
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
 * Issue #769: music in the mini player, controlled through the real
 * MainActivity from a browse screen. The song's server never answers, so the
 * player neither ends nor moves by itself.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class MiniPlayerActivityTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val server = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private lateinit var viewModel: SwarmViewModel
    private lateinit var scenario: ActivityScenario<MainActivity>
    private lateinit var activity: MainActivity

    @Before
    fun open() {
        Security.addProvider(FakeKeystore)
        // A debuggable app measures every frame, so Robolectric would never see it idle.
        application.applicationInfo.flags = application.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE.inv()
        val testViewModel = SwarmViewModel(
            InMemoryTokenStore(), "machine", "ab".repeat(32), certificate, privateKey,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        viewModel = testViewModel
        // The activity finds this view model instead of making one, which would need the TV's own keystore.
        application.registerActivityLifecycleCallbacks(object : Application.ActivityLifecycleCallbacks {
            override fun onActivityPreCreated(activity: Activity, state: Bundle?) {
                (activity as ViewModelStoreOwner).viewModelStore.put(
                    "androidx.lifecycle.ViewModelProvider.DefaultKey:" + SwarmViewModel::class.java.name, testViewModel,
                )
            }
            override fun onActivityCreated(activity: Activity, state: Bundle?) = Unit
            override fun onActivityStarted(activity: Activity) = Unit
            override fun onActivityResumed(activity: Activity) = Unit
            override fun onActivityPaused(activity: Activity) = Unit
            override fun onActivityStopped(activity: Activity) = Unit
            override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) = Unit
            override fun onActivityDestroyed(activity: Activity) = Unit
        })
        scenario = ActivityScenario.launch(MainActivity::class.java)
        scenario.onActivity { activity = it }
        await("the app never finished starting") { viewModel.state.value is UiState.Dashboard }
        set("_state", UiState.Settings("", "TV"))
        val entry = MergedEntry(
            fingerprint = "song", sources = listOf("server"),
            entry = CatalogEntry(entryKey = "song", fingerprint = "song", kind = MediaKind.TRACK, title = "Song", size = 1),
        )
        set(
            "_minimizedPlayer",
            UiState.Player(
                url = "http://127.0.0.1:${server.localPort}/song", title = "Song", playbackMode = PlaybackMode.DIRECT,
                fingerprint = "song", resumePositionSecs = 100.0, positionOffsetSecs = 0.0, maxBitrate = 1_000_000L,
                mediaDurationSecs = 600.0, entry = entry, nextEntry = null, previous = UiState.Settings("", "TV"),
                serverId = "server", sessionId = "song", musicQueueId = "queue",
            ),
        )
        await("the mini player's music never started") { PlaybackSession.current?.player?.playWhenReady == true }
    }

    @After
    fun close() {
        scenario.close()
        server.close()
        Security.removeProvider(FakeKeystore.name)
    }

    private fun <T> set(flow: String, value: T) {
        ReflectionHelpers.getField<MutableStateFlow<T>>(viewModel, flow).value = value
        settle()
    }

    private fun settle() = repeat(5) {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(50))
        compose.mainClock.advanceTimeBy(50)
        compose.waitForIdle()
    }

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 30_000_000_000L
        while (!condition()) {
            if (System.nanoTime() > deadline) throw ComposeTimeoutException(what)
            settle()
            Thread.sleep(5)
        }
    }

    private fun press(code: Int): Boolean {
        var taken = false
        compose.runOnUiThread {
            taken = activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        settle()
        return taken
    }

    private val playing get() = PlaybackSession.current!!.player.playWhenReady
    private val position get() = PlaybackSession.current!!.player.currentPosition

    @Test
    fun `the remote's media buttons control the mini player and typing still works`() {
        assertEquals(100_000L, position)
        press(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE)
        assertFalse("play/pause did not pause", playing)
        press(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE)
        assertTrue("play/pause did not play", playing)
        press(KeyEvent.KEYCODE_MEDIA_PAUSE)
        assertFalse("pause", playing)
        press(KeyEvent.KEYCODE_MEDIA_PLAY)
        assertTrue("play", playing)
        press(KeyEvent.KEYCODE_MEDIA_FAST_FORWARD)
        assertEquals(110_000L, position)
        press(KeyEvent.KEYCODE_MEDIA_REWIND)
        press(KeyEvent.KEYCODE_MEDIA_REWIND)
        assertEquals(90_000L, position)

        val field = compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.EditableText)).onFirst()
        field.performSemanticsAction(SemanticsActions.RequestFocus)
        settle()
        press(KeyEvent.KEYCODE_DPAD_CENTER) // starts editing
        press(KeyEvent.KEYCODE_A)
        assertTrue(
            "typing did not reach the field",
            field.fetchSemanticsNode().config[SemanticsProperties.EditableText].text.contains("a"),
        )
        assertTrue(playing)

        set<UiState.Player?>("_minimizedPlayer", null)
        assertEquals(null, PlaybackSession.current)
        assertFalse("a media button was taken with nothing playing", press(KeyEvent.KEYCODE_MEDIA_PAUSE))
    }

    /** A preview holds the music; when it closes, the music resumes unless the viewer paused it. */
    @Test
    fun `music paused while a preview plays does not start by itself`() {
        val preview = BrowsePreview("film", "http://127.0.0.1:${server.localPort}/film", 1_000_000, 0, "server", "preview")
        val left = mutableListOf<String>()
        mapOf(
            "not paused" to {},
            "the remote's Pause" to { press(KeyEvent.KEYCODE_MEDIA_PAUSE); Unit },
            "a voice command" to ::pauseThroughTheSystem,
        ).forEach { (label, pause) ->
            compose.runOnUiThread { PlaybackSession.current!!.player.play() }
            settle()
            set<BrowsePreview?>("_browsePreview", preview)
            await("$label: the preview never held the music") { !playing }
            pause()
            set<BrowsePreview?>("_browsePreview", null)
            repeat(5) { settle() }
            if (playing) left += label
        }
        assertEquals("the music that plays once the preview has closed", listOf("not paused"), left)
    }

    private fun pauseThroughTheSystem() {
        lateinit var future: com.google.common.util.concurrent.ListenableFuture<MediaController>
        compose.runOnUiThread {
            future = MediaController.Builder(application, PlaybackSession.current!!.token).buildAsync()
        }
        await("never connected") { future.isDone }
        compose.runOnUiThread { future.get().pause() }
        settle()
        compose.runOnUiThread { future.get().release() }
    }

    private object FakeKeystore : Provider("AndroidKeyStore", 1.0, "This test's stand-in for the TV's keystore") {
        init {
            put("KeyStore.AndroidKeyStore", FakeStore::class.java.name)
        }
        private fun readResolve(): Any = FakeKeystore
    }

    /** Holds the app's one identity and nothing else. */
    class FakeStore : KeyStoreSpi() {
        override fun engineGetKey(alias: String, password: CharArray?): Key = privateKey
        override fun engineGetCertificate(alias: String): Certificate = certificate
        override fun engineContainsAlias(alias: String) = alias == "swarm_device_identity"
        override fun engineGetCertificateChain(alias: String): Array<Certificate> = arrayOf(certificate)
        override fun engineGetCreationDate(alias: String) = Date()
        override fun engineSetKeyEntry(alias: String, key: Key, password: CharArray?, chain: Array<Certificate>?) = Unit
        override fun engineSetKeyEntry(alias: String, key: ByteArray, chain: Array<Certificate>?) = Unit
        override fun engineSetCertificateEntry(alias: String, certificate: Certificate) = Unit
        override fun engineDeleteEntry(alias: String) = Unit
        override fun engineAliases(): Enumeration<String> = Collections.enumeration(listOf("swarm_device_identity"))
        override fun engineSize() = 1
        override fun engineIsKeyEntry(alias: String) = true
        override fun engineIsCertificateEntry(alias: String) = false
        override fun engineGetCertificateAlias(certificate: Certificate): String? = null
        override fun engineStore(stream: OutputStream?, password: CharArray?) = Unit
        override fun engineLoad(stream: InputStream?, password: CharArray?) = Unit
    }

    companion object {
        private val privateKey: PrivateKey = KeyPairGenerator.getInstance("EC").generateKeyPair().private
        private val certificate = CertificateFactory.getInstance("X.509").generateCertificate(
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
