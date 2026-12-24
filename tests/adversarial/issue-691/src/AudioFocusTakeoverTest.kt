package app.swarm.tv.app

import android.app.Application
import android.content.Context
import android.media.AudioManager
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.media3.common.Player
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.PlaybackPlayerConfig
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.app.ui.screens.VideoPlayerPool
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.SkipSegment
import app.swarm.tv.core.peer.SkipSegmentKind
import java.net.InetAddress
import java.net.ServerSocket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import kotlin.concurrent.thread
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowAudioManager
import org.robolectric.util.ReflectionHelpers

/** Issue #691: what SWARM does by itself after another app has taken the sound. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class AudioFocusTakeoverTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val audio = shadowOf(context.getSystemService(Context.AUDIO_SERVICE) as AudioManager)
    private val server = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private val mediaMayLoad = CountDownLatch(1)
    private val url = "http://127.0.0.1:${server.localPort}/media.wav"

    init {
        // One minute of silence, held back until the test lets it through.
        val wav = ByteBuffer.allocate(44 + SOUND_BYTES).order(ByteOrder.LITTLE_ENDIAN)
            .put("RIFF".toByteArray()).putInt(36 + SOUND_BYTES).put("WAVEfmt ".toByteArray())
            .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(SOUND_BYTES).array()
        thread(isDaemon = true) {
            while (true) {
                val socket = runCatching { server.accept() }.getOrNull() ?: break
                thread(isDaemon = true) {
                    runCatching {
                        socket.use {
                            val request = it.getInputStream().bufferedReader()
                            var from = 0
                            generateSequence { request.readLine()?.takeIf(String::isNotEmpty) }.forEach { line ->
                                Regex("(?i)range: bytes=(\\d+)-.*").matchEntire(line)
                                    ?.let { match -> from = match.groupValues[1].toInt() }
                            }
                            mediaMayLoad.await()
                            val status = if (from == 0) {
                                "200 OK"
                            } else {
                                "206 Partial Content\r\nContent-Range: bytes $from-${wav.size - 1}/${wav.size}"
                            }
                            it.getOutputStream().apply {
                                write(
                                    ("HTTP/1.1 $status\r\nContent-Type: audio/wav\r\n" +
                                        "Content-Length: ${wav.size - from}\r\nConnection: close\r\n\r\n").toByteArray(),
                                )
                                write(wav, from, wav.size - from)
                                flush()
                            }
                        }
                    }
                }
            }
        }
    }

    @After
    fun closeServer() {
        mediaMayLoad.countDown()
        server.close()
    }

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun send(change: Int, request: ShadowAudioManager.AudioFocusRequest) {
        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            request.audioFocusRequest, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(change)
        idle()
    }

    /** Lets real loading and the screen's own clock both move on until [done]. */
    private fun waitFor(what: String, done: () -> Boolean) {
        val giveUpAt = System.nanoTime() + 20_000_000_000L
        while (!done()) {
            assertTrue("timed out waiting for $what", System.nanoTime() < giveUpAt)
            Thread.sleep(5)
            step(50)
        }
    }

    private fun step(ms: Long) {
        idle()
        compose.mainClock.advanceTimeBy(ms)
        idle()
    }

    private fun shows(tag: String) =
        compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    private fun episode(id: String, credits: Boolean) = MergedEntry(
        fingerprint = id,
        sources = listOf("server"),
        entry = CatalogEntry(
            entryKey = id,
            fingerprint = id,
            kind = MediaKind.EPISODE,
            title = id,
            size = 1,
            durationSecs = 60.0,
            skipSegments = if (credits) listOf(SkipSegment(SkipSegmentKind.CREDITS, startMs = 40_000L)) else emptyList(),
        ),
    )

    private var playing by mutableStateOf("one")

    /** The real player screen; "Up next" promotes the next episode as the ViewModel does. */
    private fun openEpisode(startSecs: Double) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            val first = playing == "one"
            PlayerScreen(
                sessionId = playing,
                url = url,
                title = playing,
                playbackMode = PlaybackMode.DIRECT,
                resumePositionSecs = if (first) startSecs else 0.0,
                positionOffsetSecs = 0.0,
                mediaDurationSecs = 60.0,
                maxBitrate = 1_000_000L,
                subtitles = emptyList(),
                entry = episode(playing, credits = first),
                recommendations = emptyList(),
                artworkUrl = { null },
                hasNext = first,
                nextTitle = "two",
                nextArtworkUrl = null,
                preloadedNext = null,
                onBack = {},
                onPositionUpdate = { _, _ -> },
                onContinue = { playing = "two" },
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
        step(50)
    }

    /** "Another app takes focus permanently: SWARM pauses, shows its normal
     * paused state, and does not start again by itself." */
    @Test
    fun `the next episode does not start by itself after another app takes the sound`() {
        mediaMayLoad.countDown()
        openEpisode(startSecs = 45.0)
        waitFor("the Up next countdown") { shows(UatTestTags.CONTINUE_OVERLAY) }
        val request = audio.lastAudioFocusRequest

        send(AudioManager.AUDIOFOCUS_LOSS, request)
        repeat(120) { step(100) }

        assertSame("SWARM took the sound back from the other app", request, audio.lastAudioFocusRequest)
        assertEquals("episode on screen", "one", playing)
    }

    /** "Another app takes focus briefly: SWARM pauses or lowers its volume,
     * then carries on, as Media3 does by default." */
    @Test
    fun `a brief loss while loading lasts until the other app is done`() {
        val pool = VideoPlayerPool(context)
        val player = pool.activate(PlaybackPlayerConfig("movie", url, "movie", 1_000_000L, emptyList(), 0.0))
        try {
            idle()
            val request = audio.lastAudioFocusRequest
            send(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, request)
            assertEquals(
                Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS, player.playbackSuppressionReason,
            )

            mediaMayLoad.countDown()
            waitFor("the movie to load") { player.playbackState == Player.STATE_READY }

            assertSame("SWARM took the sound back early", request, audio.lastAudioFocusRequest)
            assertFalse("SWARM plays over the other app", player.isPlaying)

            send(AudioManager.AUDIOFOCUS_GAIN, request)
            assertTrue("SWARM carries on afterwards", player.isPlaying)
        } finally {
            pool.release(player)
        }
    }

    /** "Focus is refused: playback does not start, and the screen shows
     * paused, not an endless spinner." */
    @Test
    fun `refused focus opens on the paused screen`() {
        mediaMayLoad.countDown()
        audio.setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)
        openEpisode(startSecs = 0.0)

        waitFor("the paused screen") { shows(UatTestTags.PAUSE_RESUME_BUTTON) }
    }

    private companion object {
        const val SOUND_BYTES = 60 * 16_000
    }
}
