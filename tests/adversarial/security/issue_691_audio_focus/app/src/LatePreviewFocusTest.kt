package app.swarm.tv.app

import android.media.AudioManager
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import androidx.compose.ui.node.RootForTest
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.platform.app.InstrumentationRegistry
import app.swarm.tv.app.data.UiState
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.MediaKind
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.robolectric.shadows.ShadowAudioManager
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #691: a card's preview has not started yet when another app takes the
 * sound from the minimized music. SWARM is told, because the music holds
 * focus, and the viewer presses nothing after that. The harness supports one
 * test per process, hence three classes.
 */
abstract class LatePreviewFocusHarness : HdmiAppHarness() {
    init {
        // A TV has no touch screen; in touch mode no card can take focus.
        InstrumentationRegistry.getInstrumentation().setInTouchMode(false)
    }

    /** Also lays the screen out, which Compose does while drawing and Robolectric never draws. */
    protected fun settle(millis: Long) = repeat((millis / 50).toInt()) {
        fun layOut(view: View) {
            if (view is RootForTest) view.measureAndLayoutForTest()
            if (view is ViewGroup) for (i in 0 until view.childCount) layOut(view.getChildAt(i))
        }
        layOut(activity.get().window.decorView)
        pump(50)
    }

    protected fun settleUntil(failure: String, done: () -> Boolean) {
        repeat(400) { if (done()) return else settle(50) }
        throw AssertionError("$failure\n${dump()}")
    }

    protected fun send(change: Int, request: ShadowAudioManager.AudioFocusRequest) {
        ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
            request.audioFocusRequest, "getOnAudioFocusChangeListener",
        ).onAudioFocusChange(change)
        settle(200)
    }

    private fun press(key: Int) {
        activity.get().dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key))
        activity.get().dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key))
        settle(200)
    }

    /** Plays a song in the mini player, with focus resting on a movie's card. */
    protected fun restOnACardWithMusic(): ExoPlayer {
        // The library opens on Movies, so it needs one for a card to rest on.
        val movie = episodes[0].entry.copy(
            entryKey = "movie", fingerprint = "movie", title = "movie", kind = MediaKind.MOVIE,
            showTitle = null, season = null, episode = null,
        )
        val state = ReflectionHelpers.getField<MutableStateFlow<UiState>>(viewModel, "_state")
        val library = state.value as UiState.Catalog
        state.value = library.copy(entries = library.entries + MergedEntry("movie", listOf(SERVER_ID), movie))
        val song = start(songs[0])
        viewModel.minimizePlayback()
        settle(200)
        activity.windowFocusChanged(true)
        activity.get().window.decorView.requestFocus(View.FOCUS_DOWN)
        return song
    }

    /** [request] is the one SWARM lost the sound with. */
    protected fun assertStaysQuiet(request: ShadowAudioManager.AudioFocusRequest) {
        settle(8_000)
        assertSame("SWARM took the sound back from the other app\n${dump()}", request, audio.lastAudioFocusRequest)
        assertFalse("SWARM plays over the other app", running().any { it.isPlaying })
    }

    /** Returns the focus request SWARM held when [change] reached it. */
    protected fun loseSoundWhileThePreviewLoads(change: Int): ShadowAudioManager.AudioFocusRequest {
        val song = restOnACardWithMusic()
        val songRequest = audio.lastAudioFocusRequest

        // Left alone, the card's preview takes the sound by itself; moving off
        // the card gives it back to the music.
        settleUntil("the preview never started") {
            !song.playWhenReady && running().size == 1 && audio.lastAudioFocusRequest !== songRequest
        }
        press(KeyEvent.KEYCODE_DPAD_UP)
        settleUntil("the music never came back") { running() == listOf(song) }

        // Back on the card: the preview is loading and the music waits for it.
        press(KeyEvent.KEYCODE_DPAD_DOWN)
        settleUntil("the music never waited for the preview") { viewModel.browsePreview.value != null && !song.playWhenReady }
        assertTrue("the preview already plays", running().isEmpty())
        val request = audio.lastAudioFocusRequest
        assertFalse("SWARM cannot hear of it", request.audioFocusRequest == audio.lastAbandonedAudioFocusRequest)

        send(change, request)
        assertStaysQuiet(request)
        return request
    }
}

/** "Another app takes focus permanently: SWARM pauses, shows its normal paused
 * state, and does not start again by itself." and "a preview with sound
 * follows the same rules". */
class LatePreviewFocusLostTest : LatePreviewFocusHarness() {
    @Test
    fun `a preview still loading does not start after another app takes the sound`() {
        loseSoundWhileThePreviewLoads(AudioManager.AUDIOFOCUS_LOSS)
    }
}

/** The same two sentences. The server decides when the preview arrives. */
class LatePreviewFocusUnansweredTest : LatePreviewFocusHarness() {
    @Test
    fun `a preview the server has not answered yet does not start after another app takes the sound`() {
        server.hold("movie")
        val song = restOnACardWithMusic()
        settleUntil("no preview was asked for") { "/play/movie" in server.requests }
        val request = audio.lastAudioFocusRequest

        send(AudioManager.AUDIOFOCUS_LOSS, request)
        assertFalse(song.playWhenReady)
        server.release("movie")
        settleUntil("the server never answered") { "movie" in server.answered }

        assertStaysQuiet(request)
    }
}

/** "Another app takes focus briefly: SWARM pauses or lowers its volume, then
 * carries on, as Media3 does by default." and "a preview with sound follows
 * the same rules". */
class LatePreviewFocusBorrowedTest : LatePreviewFocusHarness() {
    @Test
    fun `a preview still loading waits while another app borrows the sound`() {
        val request = loseSoundWhileThePreviewLoads(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT)

        send(AudioManager.AUDIOFOCUS_GAIN, request)
        settleUntil("neither the preview nor the music carried on") { running().size == 1 }
    }
}
