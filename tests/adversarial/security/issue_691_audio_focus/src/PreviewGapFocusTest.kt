package app.swarm.tv.app

import android.app.Application
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioManager
import android.net.Uri
import android.os.Looper
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.ui.screens.BrowsePreviewPlayer
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.time.Duration
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #691: minimized music is on hold for a preview that has no sound yet,
 * or none at all, when another app takes the sound. The preview then closes.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class PreviewGapFocusTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val audio = shadowOf(context.getSystemService(Context.AUDIO_SERVICE) as AudioManager)
    private var music by mutableStateOf<ExoPlayer?>(null)
    private var preview by mutableStateOf<BrowsePreview?>(null)
    private var handoff = MusicPreviewHandoff()

    private fun settle(ms: Long = 200) {
        repeat((ms / 50).toInt()) {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(50))
            compose.waitForIdle()
        }
    }

    /** As Android does: only a player that holds the sound hears that it lost
     * it. The other app is audible either way, which an app can also ask. */
    private fun otherAppTakesTheSound() {
        val media = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()
        audio.setIsMusicActive(true)
        audio.setActivePlaybackConfigurationsFor(listOf(media))
        val last = audio.lastAudioFocusRequest.audioFocusRequest
        if (last == audio.lastAbandonedAudioFocusRequest) return
        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            last, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(AudioManager.AUDIOFOCUS_LOSS)
    }

    /** "Another app takes focus permanently: SWARM pauses, shows its normal
     * paused state, and does not start again by itself." and "A preview that
     * produces no sound must not interrupt another app's music." */
    @Test
    fun `music on hold for a preview stays paused if another app took the sound meanwhile`() {
        val song = fileUrl("song.wav", wav(seconds = 600)) // Robolectric plays it much faster than real time.
        val silentServer = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1")) // Accepts, never answers.
        var previewOver = false
        compose.setContent {
            // As MainActivity wires the hoisted music player to previews.
            LaunchedEffect(music, preview?.sessionId, preview?.released) {
                music?.let { handoff.update(it, previewActive = preview?.released == false) }
            }
            preview?.let { BrowsePreviewPlayer(it, shouldPlay = true, onFinished = { previewOver = true }) }
        }

        val tookItBack = listOf(
            "still loading" to "http://127.0.0.1:${silentServer.localPort}/preview",
            "no sound" to fileUrl("silent.mp4", videoOnlyMp4(seconds = 60)),
        ).filter { (label, url) ->
            audio.setIsMusicActive(false)
            audio.setActivePlaybackConfigurationsFor(emptyList())
            handoff = MusicPreviewHandoff()
            val player = buildMusicPlayer(context)
            player.setMediaItem(MediaItem.fromUri(song))
            player.playWhenReady = true
            player.prepare()
            music = player
            compose.waitUntil(10_000) { settle(50); player.isPlaying }

            preview = BrowsePreview(label, url, 1_000_000L, 0L, "server", label)
            compose.waitUntil(10_000) { settle(50); !player.isPlaying }
            settle(1_000)
            assertFalse("$label: the preview must still be open", previewOver)
            assertNotEquals("$label: the song must still be on hold", Player.STATE_ENDED, player.playbackState)
            otherAppTakesTheSound()
            settle()
            val request = audio.lastAudioFocusRequest
            preview = null
            settle(1_000)

            val restarted = player.isPlaying || audio.lastAudioFocusRequest !== request
            music = null
            handoff.cancel()
            player.release()
            settle()
            restarted
        }.map { it.first }
        silentServer.close()

        assertEquals("previews after which SWARM took the sound back", emptyList<String>(), tookItBack)
    }

    private fun fileUrl(name: String, bytes: ByteArray): String =
        Uri.fromFile(File(context.cacheDir, name).apply { writeBytes(bytes) }).toString()

    private fun wav(seconds: Int): ByteArray {
        val data = seconds * 16_000
        return ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
            .put("RIFF".toByteArray()).putInt(36 + data).put("WAVEfmt ".toByteArray())
            .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(data).array()
    }

    private fun ints(vararg values: Int): ByteArray =
        ByteBuffer.allocate(4 * values.size).apply { values.forEach(::putInt) }.array()

    private fun box(type: String, vararg parts: ByteArray): ByteArray {
        val body = parts.fold(ByteArray(0)) { all, part -> all + part }
        return ints(8 + body.size) + type.toByteArray() + body
    }

    /** One H.263 frame shown for [seconds], and no audio track. */
    private fun videoOnlyMp4(seconds: Int): ByteArray {
        val ms = seconds * 1000
        val matrix = ints(0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000)
        val sampleEntry = box(
            "s263", ints(0, 1, 0, 0, 0, 0), ints((176 shl 16) or 144, 0x480000, 0x480000, 0, 1 shl 16),
            ByteArray(30), ints(0x0018FFFF), box("d263", ByteArray(7)),
        )
        fun moov(sampleAt: Int) = box(
            "moov",
            box("mvhd", ints(0, 0, 0, 1000, ms, 0x10000, 0x01000000, 0, 0), matrix, ByteArray(24), ints(2)),
            box(
                "trak",
                box("tkhd", ints(3, 0, 0, 1, 0, ms, 0, 0, 0, 0), matrix, ints(176 shl 16, 144 shl 16)),
                box(
                    "mdia",
                    box("mdhd", ints(0, 0, 0, 1000, ms, 0x55C40000)),
                    box("hdlr", ints(0, 0), "vide".toByteArray(), ints(0, 0, 0), ByteArray(1)),
                    box(
                        "minf",
                        box(
                            "stbl",
                            box("stsd", ints(0, 1), sampleEntry),
                            box("stts", ints(0, 1, 1, ms)),
                            box("stsc", ints(0, 1, 1, 1, 1)),
                            box("stsz", ints(0, 16, 1)),
                            box("stco", ints(0, 1, sampleAt)),
                        ),
                    ),
                ),
            ),
        )
        val ftyp = box("ftyp", "isom".toByteArray(), ints(0))
        return ftyp + moov(ftyp.size + moov(0).size + 8) + box("mdat", ByteArray(16))
    }
}
