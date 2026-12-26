package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.session.MediaController
import androidx.test.core.app.ApplicationProvider
import com.google.common.util.concurrent.ListenableFuture
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.time.Duration
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Issue #769: "Keep the state, position, title and artwork current."
 * A converted song that starts again part-way arrives as a stream holding only
 * the rest of it. The system must still be told the place in the whole song.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class ResumedSongPositionTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val application = ApplicationProvider.getApplicationContext<Application>()

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(10))
            Thread.sleep(5)
        }
    }

    @Test
    fun `the system sees the place in the whole song`() {
        // The last 60 seconds of a 260-second song.
        val data = 60 * 16_000
        val rest = File(application.cacheDir, "rest.wav").apply {
            writeBytes(
                ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
                    .put("RIFF".toByteArray()).putInt(data + 36).put("WAVEfmt ".toByteArray())
                    .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
                    .put("data".toByteArray()).putInt(data).array(),
            )
        }
        lateinit var player: ExoPlayer
        lateinit var session: PlaybackSession
        lateinit var connecting: ListenableFuture<MediaController>
        compose.runOnUiThread {
            // Robolectric plays silence instantly, so it repeats rather than ends.
            player = ExoPlayer.Builder(application).build().apply { repeatMode = Player.REPEAT_MODE_ONE }
            val controls = PlaybackControls(
                play = player::play, pause = player::pause, togglePlayPause = {},
                seekForward = {}, seekBack = {}, seekTo = {},
            )
            val song = NowPlaying("Song", null, null, null, positionOffsetMs = 200_000L, durationMs = 260_000L)
            session = PlaybackSession(application, player, { song }, { controls })
            session.inFront = true
            player.setMediaItem(MediaItem.fromUri(rest.toURI().toString()))
            player.prepare()
            player.play()
            connecting = MediaController.Builder(application, PlaybackSession.current!!.token).buildAsync()
        }
        await("never connected") { connecting.isDone }
        val controller = connecting.get()
        await("never played") { controller.isPlaying }
        val seen = controller.currentPosition
        val length = controller.duration
        compose.runOnUiThread { controller.release(); session.close(); player.release() }
        assertTrue("playing from 200000 ms of 260000, shown as $seen ms of $length", seen in 200_000L..260_000L)
    }
}
