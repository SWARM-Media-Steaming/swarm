package app.swarm.tv.app

import android.media.AudioManager
import androidx.media3.common.Player
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.peer.ByteRange
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.PeerResponseHeader
import app.swarm.tv.core.peer.PlaybackPreferences
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.transport.PeerConnection
import app.swarm.tv.core.transport.PeerResponse
import java.io.ByteArrayInputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.PrivateKey
import java.security.cert.X509Certificate
import java.util.concurrent.CountDownLatch
import org.junit.After
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.robolectric.shadows.ShadowAudioManager
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #691: another app takes the sound while a song is loading, and the
 * media server then ends that song. Media3 reports the end even while paused.
 *
 * The song has no samples at all, because Robolectric's audio output swallows
 * samples while paused, which a real one does not. The harness supports one
 * test per process, hence two classes.
 */
abstract class EndedSongFocusHarness : HdmiAppHarness() {
    private val songMayEnd = CountDownLatch(1)
    private val emptySongProxy = PeerLoopbackProxy.start()

    @After
    fun letTheServerGo() {
        songMayEnd.countDown()
        emptySongProxy.close()
    }

    protected fun send(change: Int, request: ShadowAudioManager.AudioFocusRequest) {
        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            request.audioFocusRequest, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(change)
        pump(200)
    }

    /** Returns the focus request SWARM held when [change] reached it. */
    protected fun songEndsAfterLosingTheSound(change: Int): ShadowAudioManager.AudioFocusRequest {
        val oneStreamServer = EmptyFirstSong()
        val connect = { _: SwarmDevice, _: X509Certificate, _: PrivateKey -> oneStreamServer }
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(emptySongProxy, null, connect, { _: String -> }, null, 60_000L, 60_000L, 5_000L)
        ReflectionHelpers.setField(viewModel, "catalogSession", session)

        viewModel.play(songs[0])
        pumpUntil("song1 never asked for the sound") { audio.lastAudioFocusRequest != null }
        val request = audio.lastAudioFocusRequest
        val song = livePlayer()!!

        send(change, request)
        songMayEnd.countDown()
        pumpUntil("song1 never ended") { song.isReleased || song.playbackState == Player.STATE_ENDED }
        pump(5_000)

        assertSame("SWARM took the sound back from the other app\n${dump()}", request, audio.lastAudioFocusRequest)
        return request
    }

    /**
     * The harness's server, except that song1 keeps the app waiting and then
     * turns out to be empty, and that it has room for one stream: like the
     * real server it answers 429 until the first one is stopped. So the next
     * song cannot be queued behind a paused song1, only started when it ends.
     */
    private inner class EmptyFirstSong : PeerConnection {
        @Volatile private var song1Stopped = false

        override fun request(
            path: String,
            range: ByteRange?,
            ifNoneMatch: String?,
            playback: PlaybackPreferences?,
            errorReport: ClientErrorReport?,
            like: LikeToggle?,
        ): PeerResponse {
            if (path.startsWith("/stop/song1")) song1Stopped = true
            if (path.startsWith("/play/song2") && !song1Stopped) {
                return PeerResponse(PeerResponseHeader(status = 429, len = 0), ByteArrayInputStream(ByteArray(0)))
            }
            if (!path.startsWith("/stream/song1")) {
                return server.request(path, range, ifNoneMatch, playback, errorReport, like)
            }
            songMayEnd.await()
            val empty = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
                .put("RIFF".toByteArray()).putInt(36).put("WAVEfmt ".toByteArray())
                .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
                .put("data".toByteArray()).putInt(0).array()
            return PeerResponse(
                PeerResponseHeader(status = 200, len = empty.size.toLong(), contentType = "audio/wav"),
                ByteArrayInputStream(empty),
            )
        }
    }
}

/** "Another app takes focus permanently: SWARM pauses, shows its normal paused
 * state, and does not start again by itself." */
class EndedSongFocusLostTest : EndedSongFocusHarness() {
    @Test
    fun `a song that ends after another app took the sound does not start the next one`() {
        songEndsAfterLosingTheSound(AudioManager.AUDIOFOCUS_LOSS)
    }
}

/** "Another app takes focus briefly: SWARM pauses or lowers its volume, then
 * carries on, as Media3 does by default." */
class EndedSongFocusBorrowedTest : EndedSongFocusHarness() {
    @Test
    fun `a song that ends while another app borrows the sound waits to start the next one`() {
        val request = songEndsAfterLosingTheSound(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT)

        send(AudioManager.AUDIOFOCUS_GAIN, request)
        pumpUntil("the queue never carried on") { "song2" in server.answered && running().size == 1 }
        assertTrue(livePlayer()!!.playWhenReady)
    }
}
