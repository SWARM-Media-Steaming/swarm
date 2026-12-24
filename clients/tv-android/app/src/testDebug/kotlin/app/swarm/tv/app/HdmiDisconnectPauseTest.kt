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
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.PlayerView
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.AudioDeviceInfoBuilder
import org.robolectric.util.ReflectionHelpers
import java.time.Duration

/**
 * Issue #692: unplugging HDMI (or the TV switching input or turning off)
 * pauses playback, and it stays paused. Simulated audio device events drive
 * the real video player screen and the call the song players share.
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

    @Test
    fun `removing HDMI pauses a video at its position until play is pressed`() {
        plug(hdmi)
        lateinit var root: View
        val saved = mutableListOf<Double>()
        compose.setContent {
            root = LocalView.current
            PlayerScreen(
                sessionId = "session",
                url = "http://127.0.0.1:1/movie.mp4",
                title = "Movie",
                playbackMode = PlaybackMode.DIRECT,
                resumePositionSecs = 90.0,
                positionOffsetSecs = 0.0,
                mediaDurationSecs = 600.0,
                maxBitrate = 4_000_000L,
                subtitles = emptyList(),
                entry = MergedEntry(
                    fingerprint = "movie",
                    sources = listOf("server"),
                    entry = CatalogEntry(entryKey = "movie", fingerprint = "movie", kind = MediaKind.MOVIE, title = "Movie", size = 1),
                ),
                recommendations = emptyList(),
                artworkUrl = { null },
                hasNext = false,
                nextTitle = null,
                nextArtworkUrl = null,
                preloadedNext = null,
                onBack = {},
                onPositionUpdate = { position, _ -> saved += position },
                onContinue = {},
                onPlayRecommendation = {},
                onPreloadNext = {},
                onSeekOutsideBuffer = { _, _ -> },
                onPlaybackSessionExpired = { _, _ -> },
                onServerOffline = {},
                onPlaybackRuntimeError = { _, _ -> },
                onPlaybackBuffering = {},
                onPlaybackQualityReduced = {},
                onReportProblem = { _, _ -> },
            )
        }
        compose.waitForIdle()
        val player = findPlayerView(root)!!.player!!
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
