package app.swarm.tv.app

import android.app.Application
import android.content.Context
import android.media.AudioManager
import android.net.Uri
import android.os.Looper
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.media3.common.MediaItem
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.BrowsePreviewPlayer
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.time.Duration
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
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

/** Issue #691: hover previews and the minimized music they pause. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class PreviewFocusTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val audio = shadowOf(context.getSystemService(Context.AUDIO_SERVICE) as AudioManager)
    private var preview by mutableStateOf<BrowsePreview?>(null)

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun send(change: Int, request: ShadowAudioManager.AudioFocusRequest) {
        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            request.audioFocusRequest, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(change)
        idle()
    }

    /** One minute of quiet sound data, a real audio track. */
    private fun soundUrl(): String {
        val data = 60 * 16_000
        val wav = ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
            .put("RIFF".toByteArray()).putInt(36 + data).put("WAVEfmt ".toByteArray())
            .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(data).array()
        return Uri.fromFile(File(context.cacheDir, "sound.wav").apply { writeBytes(wav) }).toString()
    }

    private fun previewOf(url: String) = BrowsePreview("card", url, 1_000_000L, 0L, "server", "preview")

    /** "Another app takes focus briefly: SWARM pauses or lowers its volume,
     * then carries on, as Media3 does by default." and "a preview with sound
     * follows the same rules". */
    @Test
    fun `music paused for a preview waits while another app briefly has the sound`() {
        val music = buildMusicPlayer(context)
        try {
            music.setMediaItem(MediaItem.fromUri(soundUrl()))
            music.playWhenReady = true
            music.prepare()
            val handoff = MusicPreviewHandoff()
            compose.setContent {
                // As MainActivity wires the hoisted music player to previews.
                LaunchedEffect(preview?.sessionId, preview?.released) {
                    handoff.update(music, previewActive = preview?.released == false)
                }
                preview?.let {
                    BrowsePreviewPlayer(it, shouldPlay = true, onFinished = {}, hasVideo = false)
                }
            }
            compose.waitUntil(10_000) { idle(); music.isPlaying }
            val musicRequest = audio.lastAudioFocusRequest

            preview = previewOf(soundUrl())
            compose.waitUntil(10_000) { idle(); audio.lastAudioFocusRequest !== musicRequest }
            assertFalse("music gave way to the preview", music.playWhenReady)
            val previewRequest = audio.lastAudioFocusRequest
            assertNotSame(musicRequest, previewRequest)

            send(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, previewRequest)
            preview = null
            compose.waitForIdle()
            idle()

            assertFalse("music plays while the other app has the sound", music.isPlaying)
            assertSame("SWARM took the sound back early", previewRequest, audio.lastAudioFocusRequest)
        } finally {
            music.release()
        }
    }

    /** "A preview that produces no sound must not interrupt another app's music." */
    @Test
    fun `a preview with no sound never asks for focus`() {
        val file = File(context.cacheDir, "silent.mp4").apply { writeBytes(videoOnlyMp4()) }
        var finished = false
        compose.setContent {
            preview?.let { BrowsePreviewPlayer(it, shouldPlay = true, onFinished = { finished = true }) }
        }
        preview = previewOf(Uri.fromFile(file).toString())
        compose.waitUntil(10_000) { shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(20)); finished }

        // A preview that failed instead of playing to its end removes itself.
        compose.onNodeWithTag(UatTestTags.BROWSE_PREVIEW_PREFIX + "preview").assertExists()
        assertNull(audio.lastAudioFocusRequest)
    }

    private fun box(type: String, vararg parts: ByteArray): ByteArray {
        val body = parts.fold(ByteArray(0)) { all, part -> all + part }
        return ints(8 + body.size) + type.toByteArray() + body
    }

    private fun ints(vararg values: Int): ByteArray =
        ByteBuffer.allocate(4 * values.size).apply { values.forEach(::putInt) }.array()

    /** One second of one H.263 frame, and no audio track. */
    private fun videoOnlyMp4(): ByteArray {
        val ftyp = box("ftyp", "isom".toByteArray(), ints(0))
        val matrix = ints(0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000)
        val sampleEntry = box(
            "s263", ints(0, 1, 0, 0, 0, 0), ints((176 shl 16) or 144, 0x480000, 0x480000, 0, 1 shl 16),
            ByteArray(30), ints(0x0018FFFF),
        )
        fun moov(sampleAt: Int) = box(
            "moov",
            box("mvhd", ints(0, 0, 0, 1000, 1000, 0x10000, 0x01000000, 0, 0), matrix, ByteArray(24), ints(2)),
            box(
                "trak",
                box("tkhd", ints(3, 0, 0, 1, 0, 1000, 0, 0, 0, 0), matrix, ints(176 shl 16, 144 shl 16)),
                box(
                    "mdia",
                    box("mdhd", ints(0, 0, 0, 1000, 1000, 0x55C40000)),
                    box("hdlr", ints(0, 0), "vide".toByteArray(), ints(0, 0, 0), ByteArray(1)),
                    box(
                        "minf",
                        box(
                            "stbl",
                            box("stsd", ints(0, 1), sampleEntry),
                            box("stts", ints(0, 1, 1, 1000)),
                            box("stsc", ints(0, 1, 1, 1, 1)),
                            box("stsz", ints(0, 16, 1)),
                            box("stco", ints(0, 1, sampleAt)),
                        ),
                    ),
                ),
            ),
        )
        return ftyp + moov(ftyp.size + moov(0).size + 8) + box("mdat", ByteArray(16))
    }
}
