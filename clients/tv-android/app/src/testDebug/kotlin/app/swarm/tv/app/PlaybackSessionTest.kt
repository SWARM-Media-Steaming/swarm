package app.swarm.tv.app

import android.app.Application
import android.graphics.Bitmap
import android.os.Looper
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.Lifecycle
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.session.MediaController
import androidx.media3.ui.PlayerView
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.ui.screens.BrowsePreviewPlayer
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.ByteArrayOutputStream
import java.io.File
import java.time.Duration

/**
 * Issue #769: playback is registered with the system, so voice commands and
 * system controls reach it, and the remote's media buttons work while music is
 * in the mini player. Commands arrive here through a real media controller.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class PlaybackSessionTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val application = ApplicationProvider.getApplicationContext<Application>()

    private fun idle(millis: Long = 100) {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(millis))
        compose.mainClock.advanceTimeBy(millis)
        compose.waitForIdle()
    }

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            idle(50)
            Thread.sleep(5)
        }
    }

    private fun controller(): MediaController {
        val session = checkNotNull(PlaybackSession.current) { "no active session" }
        lateinit var future: com.google.common.util.concurrent.ListenableFuture<MediaController>
        compose.runOnUiThread { future = MediaController.Builder(application, session.token).buildAsync() }
        await("never connected") { future.isDone }
        return future.get()
    }

    private fun send(command: () -> Unit) {
        compose.runOnUiThread(command)
        repeat(3) { idle() }
    }

    private class Presses {
        val log = mutableListOf<String>()
        val controls = PlaybackControls(
            play = { log += "play" }, pause = { log += "pause" }, togglePlayPause = { log += "toggle" },
            seekForward = { log += "forward" }, seekBack = { log += "back" }, seekTo = { log += "seek $it" },
            next = { log += "next" }, previous = { log += "previous" },
        )
    }

    @Test
    fun `a song's session takes each command once, names it, and never shows an address`() {
        val presses = Presses()
        var shown by mutableStateOf(true)
        lateinit var player: ExoPlayer
        compose.setContent {
            if (shown) {
                val context = LocalContext.current
                player = remember {
                    ExoPlayer.Builder(context).build().apply {
                        setMediaItem(MediaItem.fromUri("http://127.0.0.1:1/secret-token/song.m4a"))
                        playWhenReady = true
                        prepare()
                    }
                }
                PublishPlaybackSession(
                    player,
                    // Started part-way: the stream holds only the rest of the song.
                    NowPlaying(
                        "Sneaky Snitch", "Kevin MacLeod", "Sampler", artworkUrl = null,
                        positionOffsetMs = 200_000L, durationMs = 260_000L,
                    ),
                    presses.controls,
                )
            }
        }
        compose.waitForIdle()
        val controller = controller()

        assertEquals("Sneaky Snitch", controller.mediaMetadata.title)
        assertEquals("Kevin MacLeod", controller.mediaMetadata.artist)
        assertEquals("place in the whole song", 200_000L to 260_000L, controller.currentPosition to controller.duration)
        val item = checkNotNull(controller.currentMediaItem)
        assertNull(item.localConfiguration)
        assertNull(item.requestMetadata.mediaUri)
        assertNull(controller.currentManifest)
        assertFalse("secret-token" in "${item.mediaId} ${controller.playerError?.message}")

        // The stand-in actions change nothing, so each command is one press.
        send { controller.pause() }
        send { controller.seekTo(42_000L) }
        send { controller.seekForward() }
        send { controller.seekBack() }
        send { controller.seekToNext() }
        send { controller.seekToPrevious() }
        assertEquals(listOf("pause", "seek 42000", "forward", "back", "next", "previous"), presses.log)

        compose.activityRule.scenario.moveToState(Lifecycle.State.STARTED)
        assertNull("left the app", PlaybackSession.current)
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        await("not back") { PlaybackSession.current != null }
        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
        assertNull("player closed", PlaybackSession.current)
        compose.runOnUiThread { player.release() }
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE) // really decodes the pictures
    fun `a cover is published, and one that would unpack to a huge picture is shrunk`() {
        var now = NowPlaying("Song", null, null, artworkUrl = null)
        lateinit var player: ExoPlayer
        lateinit var session: PlaybackSession
        compose.runOnUiThread {
            player = ExoPlayer.Builder(application).build()
            player.setMediaItem(MediaItem.fromUri("http://127.0.0.1:1/song"))
            session = PlaybackSession(application, player, { now }, { Presses().controls })
            session.inFront = true
        }
        val controller = controller()

        mapOf("ordinary" to 320, "huge" to 2_000).forEach { (label, side) ->
            val file = ByteArrayOutputStream().also {
                Bitmap.createBitmap(side, side, Bitmap.Config.RGB_565).compress(Bitmap.CompressFormat.PNG, 100, it)
            }.toByteArray()
            now = now.copy(artworkUrl = label)
            compose.runOnUiThread { session.showCover(label, file) }
            await("$label: never published") { controller.mediaMetadata.artworkData?.contentEquals(file) == true }

            // What the session itself unpacks the cover with, for the system.
            val shown = PlaybackSession.current!!.bitmapLoader.loadBitmapFromMetadata(controller.mediaMetadata)!!.get()
            assertTrue("$label: ${shown.width}x${shown.height}", shown.width in 200..512 && shown.height == shown.width)
        }
        compose.runOnUiThread { controller.release(); session.close(); player.release() }
    }

    @Test
    fun `a film's and an episode's session play, pause and seek the video, and go with it`() {
        var kind by mutableStateOf<MediaKind?>(MediaKind.MOVIE)
        lateinit var root: View
        compose.setContent {
            root = LocalView.current
            kind?.let { video(it) }
        }
        compose.waitForIdle()

        for (next in listOf(MediaKind.EPISODE, null)) {
            val player = findPlayerView(root)!!.player!!
            val playing = mutableListOf<Boolean>()
            compose.runOnUiThread {
                player.addListener(object : Player.Listener {
                    override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                        playing += playWhenReady
                    }
                })
            }
            val controller = controller()
            assertNull(controller.currentMediaItem?.localConfiguration)

            send { controller.pause() }
            send { controller.play() }
            assertEquals(listOf(false, true), playing)
            send { controller.seekTo(200_000L) }
            assertEquals(200_000L, player.currentPosition)
            // As the remote's fast forward: one 15-second step, after its pause for more
            // presses and its wait for the seek before it, which never loads here.
            send { controller.seekForward() }
            idle(4_000)
            assertEquals(215_000L, player.currentPosition)

            compose.runOnUiThread { controller.release(); kind = next }
            repeat(3) { idle() }
        }
        assertNull(PlaybackSession.current)
    }

    @Test
    fun `the session goes when playback ends, and a browse preview never has one`() {
        // A tenth of a second of silence, so it really ends.
        val data = 1_600
        val wav = File(application.cacheDir, "short.wav").apply {
            writeBytes(
                java.nio.ByteBuffer.allocate(44 + data).order(java.nio.ByteOrder.LITTLE_ENDIAN)
                    .put("RIFF".toByteArray()).putInt(data + 36).put("WAVEfmt ".toByteArray())
                    .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
                    .put("data".toByteArray()).putInt(data).array(),
            )
        }
        var preview by mutableStateOf(false)
        lateinit var player: ExoPlayer
        compose.setContent {
            if (preview) {
                BrowsePreviewPlayer(BrowsePreview("key", wav.toURI().toString(), 1_000_000, 0, "server", "preview"), true, {})
            } else {
                val context = LocalContext.current
                player = remember { ExoPlayer.Builder(context).build() }
                PublishPlaybackSession(player, NowPlaying("Song", null, null, null), Presses().controls)
            }
        }
        compose.waitForIdle()
        assertNotNull(PlaybackSession.current)
        compose.runOnUiThread {
            player.setMediaItem(MediaItem.fromUri(wav.toURI().toString()))
            player.prepare()
            player.play()
        }
        await("the song never ended") { player.playbackState == Player.STATE_ENDED }
        await("still registered") { PlaybackSession.current == null }

        compose.runOnUiThread { preview = true }
        repeat(5) { idle() }
        assertNull(PlaybackSession.current)
    }

    @Test
    fun `media buttons reach the mini player, and every other key is left alone`() {
        val presses = Presses()
        val keys = MiniPlayerKeys()
        fun press(code: Int) = listOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP).map { keys.dispatch(KeyEvent(it, code)) }
        val media = mapOf(
            KeyEvent.KEYCODE_MEDIA_PLAY to "play",
            KeyEvent.KEYCODE_MEDIA_PAUSE to "pause",
            KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE to "toggle",
            KeyEvent.KEYCODE_MEDIA_FAST_FORWARD to "forward",
            KeyEvent.KEYCODE_MEDIA_REWIND to "back",
        )

        media.keys.forEach { assertEquals("nothing playing", listOf(false, false), press(it)) }
        assertEquals(emptyList<String>(), presses.log)

        keys.controls = presses.controls
        media.forEach { (code, action) ->
            presses.log.clear()
            assertEquals(action, listOf(true, true), press(code))
            assertEquals(listOf(action), presses.log)
        }
        presses.log.clear()
        listOf(
            KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_ENTER,
            KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_MENU, KeyEvent.KEYCODE_A,
        ).forEach { assertEquals(listOf(false, false), press(it)) }
        assertTrue(presses.log.isEmpty())
    }

    @androidx.compose.runtime.Composable
    private fun video(kind: MediaKind) {
        PlayerScreen(
            sessionId = kind.name, url = "http://127.0.0.1:1/video.mp4", title = "Video",
            playbackMode = PlaybackMode.DIRECT, resumePositionSecs = 90.0, positionOffsetSecs = 0.0,
            mediaDurationSecs = 600.0, maxBitrate = 4_000_000L, subtitles = emptyList(),
            entry = MergedEntry(
                fingerprint = kind.name,
                sources = listOf("server"),
                entry = CatalogEntry(entryKey = kind.name, fingerprint = kind.name, kind = kind, title = "Video", size = 1),
            ),
            recommendations = emptyList(), artworkUrl = { null }, hasNext = false, nextTitle = null,
            nextArtworkUrl = null, preloadedNext = null, onBack = {}, onPositionUpdate = { _, _ -> }, onContinue = {},
            onPlayRecommendation = {}, onPreloadNext = {}, onSeekOutsideBuffer = { _, _ -> },
            onPlaybackSessionExpired = { _, _ -> }, onServerOffline = {}, onPlaybackRuntimeError = { _, _ -> },
            onPlaybackBuffering = {}, onPlaybackQualityReduced = {}, onReportProblem = { _, _ -> },
        )
    }

    private fun findPlayerView(view: View): PlayerView? = view as? PlayerView
        ?: (view as? ViewGroup)?.let { group ->
            (0 until group.childCount).firstNotNullOfOrNull { findPlayerView(group.getChildAt(it)) }
        }
}
