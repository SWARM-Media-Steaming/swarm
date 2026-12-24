package app.swarm.tv.app

import android.app.Application
import android.content.Context
import android.graphics.Bitmap
import android.media.AudioManager
import android.net.Uri
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.ui.screens.BrowsePreviewPlayer
import app.swarm.tv.app.ui.screens.PlaybackPlayerConfig
import app.swarm.tv.app.ui.screens.VideoPlayerPool
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.After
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
import org.robolectric.util.ReflectionHelpers

/** Issue #691: SWARM's players take and give up audio focus, so they are never
 * heard over another app and never silence each other. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class PlayerAudioFocusTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val audio = shadowOf(context.getSystemService(Context.AUDIO_SERVICE) as AudioManager)
    private val pool = VideoPlayerPool(context)
    private val players = mutableListOf<ExoPlayer>()

    @After
    fun releasePlayers() {
        players.forEach { it.release() }
    }

    private fun video(session: String = "movie"): ExoPlayer =
        pool.activate(
            PlaybackPlayerConfig(
                sessionId = session,
                url = soundFile(),
                title = session,
                maxBitrate = 1_000_000L,
                subtitles = emptyList(),
                resumePositionSecs = 0.0,
            ),
        ).also { players += it; idle() }

    private fun song(): ExoPlayer =
        buildMusicPlayer(context).also {
            players += it
            it.setMediaItem(MediaItem.fromUri(soundFile()))
            it.playWhenReady = true
            it.prepare()
            idle()
        }

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    /** The focus request a player made last; its listener is how the system reaches that player. */
    private fun lastRequest() = audio.lastAudioFocusRequest

    private fun send(change: Int, request: org.robolectric.shadows.ShadowAudioManager.AudioFocusRequest = lastRequest()) {
        val listener = request.listener
            ?: ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
                request.audioFocusRequest, "getOnAudioFocusChangeListener",
            )
        listener.onAudioFocusChange(change)
        idle()
    }

    private fun abandoned() = audio.lastAbandonedAudioFocusRequest

    /** A tenth of a second of silence; a real audio track for Media3 to select. */
    private fun soundFile(): String {
        val data = 1_600
        val wav = ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
            .put("RIFF".toByteArray()).putInt(36 + data).put("WAVEfmt ".toByteArray())
            .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(data)
        return Uri.fromFile(File(context.cacheDir, "tone.wav").apply { writeBytes(wav.array()) }).toString()
    }

    @Test
    fun `starting a video or a song requests focus for that kind of content`() {
        listOf(
            Triple("video", C.AUDIO_CONTENT_TYPE_MOVIE, { video() }),
            Triple("song", C.AUDIO_CONTENT_TYPE_MUSIC, { song() }),
        ).forEach { (label, contentType, start) ->
            val player = start()

            val request = lastRequest().audioFocusRequest
            assertEquals(label, AudioManager.AUDIOFOCUS_GAIN, request.focusGain)
            assertEquals(label, contentType, request.audioAttributes.contentType)
            assertEquals(label, C.USAGE_MEDIA, request.audioAttributes.usage)
            assertTrue(label, player.playWhenReady)
        }
    }

    @Test
    fun `permanent loss pauses for good and brief loss carries on`() {
        listOf("video" to { video() }, "song" to { song() }).forEach { (label, start) ->
            val player = start()
            val request = lastRequest()

            send(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, request)
            assertEquals(label, Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS, player.playbackSuppressionReason)
            send(AudioManager.AUDIOFOCUS_GAIN, request)
            assertEquals(label, Player.PLAYBACK_SUPPRESSION_REASON_NONE, player.playbackSuppressionReason)
            assertTrue(label, player.playWhenReady)

            send(AudioManager.AUDIOFOCUS_LOSS, request)
            assertFalse(label, player.playWhenReady)
            send(AudioManager.AUDIOFOCUS_GAIN, request)
            assertFalse(label, player.playWhenReady)
        }
    }

    @Test
    fun `refused focus leaves the player paused`() {
        audio.setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)

        listOf("video" to { video() }, "song" to { song() }).forEach { (label, start) ->
            assertFalse(label, start().playWhenReady)
        }
    }

    @Test
    fun `pause stop and close release focus and play asks again`() {
        listOf<Pair<String, (ExoPlayer) -> Unit>>(
            "pause" to { it.pause() },
            "stop" to { it.stop() },
            "close" to { it.release() },
        ).forEach { (label, end) ->
            val player = song()
            val request = lastRequest().audioFocusRequest

            end(player)
            idle()

            assertEquals(label, request, abandoned())
        }

        val paused = video()
        paused.pause()
        idle()
        audio.setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)
        paused.play()
        idle()
        assertFalse("play after pause asks again", paused.playWhenReady)
    }

    @Test
    fun `the next episode or song plays when the old player loses focus to it`() {
        listOf<Triple<String, () -> ExoPlayer, () -> ExoPlayer>>(
            Triple("episode", { video("one") }, { video("two") }),
            Triple("preloaded episode", { video("three") }, {
                pool.preload(PlaybackPlayerConfig("four", soundFile(), "four", 1_000_000L, emptyList(), 0.0))
                idle()
                val before = lastRequest()
                video("four").also { assertTrue("promotion requests focus", lastRequest() !== before) }
            }),
            Triple("song", { song() }, { song() }),
        ).forEach { (label, first, second) ->
            first()
            val oldRequest = lastRequest()
            val next = second()

            send(AudioManager.AUDIOFOCUS_LOSS, oldRequest)

            assertTrue(label, next.playWhenReady)
        }
    }

    @Test
    fun `a preview with sound takes focus and full playback takes over from it`() {
        var showPreview by mutableStateOf(true)
        compose.setContent {
            if (showPreview) {
                BrowsePreviewPlayer(
                    preview = BrowsePreview("song", soundFile(), 1_000_000L, 0L, "server", "preview"),
                    shouldPlay = true,
                    onFinished = {},
                    hasVideo = false,
                )
            }
        }
        compose.waitUntil(10_000) { idle(); audio.lastAudioFocusRequest != null }
        val previewRequest = lastRequest()
        assertEquals(C.AUDIO_CONTENT_TYPE_MUSIC, previewRequest.audioFocusRequest.audioAttributes.contentType)

        val movie = video()
        send(AudioManager.AUDIOFOCUS_LOSS, previewRequest)
        showPreview = false
        compose.waitForIdle()

        assertTrue(movie.playWhenReady)
    }

    @Test
    fun `a stream with no sound does not hold focus`() {
        val picture = File(context.cacheDir, "still.png")
        picture.outputStream().use { Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it) }
        val player = ExoPlayer.Builder(context).buildWithAudioFocus(C.AUDIO_CONTENT_TYPE_MOVIE).also { players += it }
        player.setMediaItem(MediaItem.Builder().setUri(Uri.fromFile(picture)).setImageDurationMs(5_000).build())
        player.prepare()
        compose.waitUntil(10_000) { idle(); !player.currentTracks.isEmpty }

        player.play()
        idle()

        assertTrue(player.playWhenReady)
        assertNull(audio.lastAudioFocusRequest)
    }

    @Test
    fun `minimized music resumes after a preview unless another app took over`() {
        listOf(false, true).forEach { otherAppTookOver ->
            val handoff = MusicPreviewHandoff()
            val music = song()

            handoff.update(music, previewActive = true)
            assertFalse(music.playWhenReady)
            if (otherAppTookOver) {
                val preview = video("preview-$otherAppTookOver")
                send(AudioManager.AUDIOFOCUS_LOSS)
                assertFalse(preview.playWhenReady)
            }
            handoff.update(music, previewActive = false)
            idle()

            assertEquals("other app took over: $otherAppTookOver", !otherAppTookOver, music.playWhenReady)
        }
    }
}
