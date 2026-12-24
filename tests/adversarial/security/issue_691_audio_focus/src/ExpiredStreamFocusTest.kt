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
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import java.net.InetAddress
import java.net.ServerSocket
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import org.junit.After
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/** Issue #691: what a media server can make a paused SWARM do. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class ExpiredStreamFocusTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val audio = shadowOf(context.getSystemService(Context.AUDIO_SERVICE) as AudioManager)

    /** Keeps the stream waiting, as during an outage, then no longer knows it. */
    private val server = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private val serverIsBack = CountDownLatch(1)
    private val refused = AtomicInteger()

    init {
        thread(isDaemon = true) {
            while (true) {
                val socket = runCatching { server.accept() }.getOrNull() ?: break
                thread(isDaemon = true) {
                    runCatching {
                        socket.use {
                            val request = it.getInputStream().bufferedReader()
                            while (!request.readLine().isNullOrEmpty()) Unit
                            serverIsBack.await()
                            it.getOutputStream().apply {
                                write("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".toByteArray())
                                flush()
                            }
                            refused.incrementAndGet()
                        }
                    }
                }
            }
        }
    }

    @After
    fun closeServer() {
        serverIsBack.countDown()
        server.close()
    }

    private fun step() {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(10))
        compose.mainClock.advanceTimeBy(20)
        Thread.sleep(3)
    }

    private fun waitFor(what: String, done: () -> Boolean) {
        val giveUpAt = System.nanoTime() + 20_000_000_000L
        while (!done()) {
            assertTrue("timed out waiting for $what", System.nanoTime() < giveUpAt)
            step()
        }
    }

    private fun shows(tag: String) =
        compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    /** "Another app takes focus permanently: SWARM pauses, shows its normal
     * paused state, and does not start again by itself." */
    @Test
    fun `an expired stream does not take the sound back from another app`() {
        var session by mutableStateOf("one")
        val url = "http://127.0.0.1:${server.localPort}/media.wav"
        compose.mainClock.autoAdvance = false
        compose.setContent {
            PlayerScreen(
                sessionId = session,
                url = url,
                title = "movie",
                playbackMode = PlaybackMode.DIRECT,
                resumePositionSecs = 0.0,
                positionOffsetSecs = 0.0,
                mediaDurationSecs = 60.0,
                maxBitrate = 1_000_000L,
                subtitles = emptyList(),
                entry = MergedEntry(
                    fingerprint = "movie",
                    sources = listOf("server"),
                    entry = CatalogEntry(
                        entryKey = "movie",
                        fingerprint = "movie",
                        kind = MediaKind.MOVIE,
                        title = "movie",
                        size = 1,
                        durationSecs = 60.0,
                    ),
                ),
                recommendations = emptyList(),
                artworkUrl = { null },
                hasNext = false,
                nextTitle = null,
                nextArtworkUrl = null,
                preloadedNext = null,
                onBack = {},
                onPositionUpdate = { _, _ -> },
                onContinue = {},
                onPlayRecommendation = {},
                onPreloadNext = {},
                onSeekOutsideBuffer = { _, _ -> },
                // As SwarmViewModel.recoverExpiredPlaybackSession does: a new
                // session for the same movie, which is not opened paused.
                onPlaybackSessionExpired = { _, _ -> session = "two" },
                onServerOffline = {},
                onPlaybackRuntimeError = { _, _ -> },
                onPlaybackBuffering = {},
                onPlaybackQualityReduced = {},
                onReportProblem = { _, _ -> },
            )
        }
        waitFor("the movie to ask for the sound") { audio.lastAudioFocusRequest != null }
        val request = audio.lastAudioFocusRequest

        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            request.audioFocusRequest, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(AudioManager.AUDIOFOCUS_LOSS)
        waitFor("the paused screen") { shows(UatTestTags.PAUSE_RESUME_BUTTON) }

        serverIsBack.countDown()
        waitFor("the server to refuse the old stream") { refused.get() > 0 }
        repeat(200) { step() }

        assertSame("SWARM took the sound back from the other app", request, audio.lastAudioFocusRequest)
    }
}
