package app.swarm.tv.app

import android.media.AudioManager
import androidx.media3.common.Player
import app.swarm.tv.app.data.UiState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test
import org.robolectric.shadows.ShadowAudioManager
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #691: the Up next countdown has run out, the ended episode is still on
 * screen, and the next episode's stream is on its way when another app takes
 * the sound. The harness supports one test per process, hence two classes.
 */
abstract class QueuedEpisodeFocusHarness : HdmiAppHarness() {
    protected fun send(change: Int, request: ShadowAudioManager.AudioFocusRequest) {
        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            request.audioFocusRequest, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(change)
        pump(200)
    }

    /** Returns the focus request SWARM held when [change] reached it. */
    protected fun loseSoundWhileNextEpisodeIsFetched(change: Int): ShadowAudioManager.AudioFocusRequest {
        val episode = start(episodes[0])
        server.hold("episode2")
        episode.seekTo(episode.duration - 500)
        pumpUntil("episode1 never ended") { episode.playbackState == Player.STATE_ENDED }
        pump(10_000) // the countdown runs out and waits for the stream
        assertEquals("episode1", (viewModel.state.value as UiState.Player).fingerprint)
        val request = audio.lastAudioFocusRequest

        send(change, request)
        server.release("episode2")
        pumpUntil("episode2 was never served") { "episode2" in server.answered }
        pump(5_000)

        assertSame("SWARM took the sound back from the other app", request, audio.lastAudioFocusRequest)
        return request
    }
}

/** "Another app takes focus permanently: SWARM pauses, shows its normal paused
 * state, and does not start again by itself." */
class QueuedEpisodeFocusLostTest : QueuedEpisodeFocusHarness() {
    @Test
    fun `next episode still being fetched does not start after another app takes the sound`() {
        loseSoundWhileNextEpisodeIsFetched(AudioManager.AUDIOFOCUS_LOSS)
    }
}

/** "Another app takes focus briefly: SWARM pauses or lowers its volume, then
 * carries on, as Media3 does by default." */
class QueuedEpisodeFocusBorrowedTest : QueuedEpisodeFocusHarness() {
    @Test
    fun `next episode still being fetched waits until the other app is done`() {
        val request = loseSoundWhileNextEpisodeIsFetched(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT)

        send(AudioManager.AUDIOFOCUS_GAIN, request)
        pumpUntil("episode2 never carried on") {
            (viewModel.state.value as? UiState.Player)?.fingerprint == "episode2" && running().size == 1
        }
    }
}
