package app.swarm.tv.app

import android.view.KeyEvent
import androidx.media3.common.C
import androidx.media3.common.Player
import app.swarm.tv.app.ui.screens.MUSIC_SEEK_STEP_MS
import app.swarm.tv.app.ui.screens.PreviousButtonAction
import app.swarm.tv.app.ui.screens.RemotePlaybackAction
import app.swarm.tv.app.ui.screens.previousButtonAction
import app.swarm.tv.app.ui.screens.remotePlaybackAction

/**
 * What the viewer can do to whatever is playing. The remote's media buttons and
 * the system's media session both end up here, so they behave the same.
 */
internal class PlaybackControls(
    val play: () -> Unit,
    val pause: () -> Unit,
    val togglePlayPause: () -> Unit,
    val seekForward: () -> Unit,
    val seekBack: () -> Unit,
    /** An absolute position in the film or song. */
    val seekTo: (positionMs: Long) -> Unit,
    /** Null where the player has no next or previous. */
    val next: (() -> Unit)? = null,
    val previous: (() -> Unit)? = null,
)

/**
 * The actions for the music player, full screen or minimized. [offsetMs] is
 * where its position 0 falls in the song.
 *
 * A preview may have the music on hold, already paused and waiting to resume.
 * What the viewer asks for then counts for more: a pause withdraws the resume
 * from [handoff], and a play drops the preview, which would otherwise take the
 * sound back once it has loaded.
 */
internal fun musicControls(
    player: Player?,
    offsetMs: Long,
    handoff: MusicPreviewHandoff,
    stopPreview: () -> Unit,
    next: () -> Unit,
    previousTrack: () -> Unit,
): PlaybackControls {
    fun play() {
        val wasPaused = player?.playWhenReady == false
        player?.play()
        if (wasPaused) stopPreview()
    }
    fun pause() {
        handoff.cancel()
        player?.pause()
    }
    fun seekBy(deltaMs: Long) {
        if (player == null) return
        val target = (player.currentPosition + deltaMs).coerceAtLeast(0L)
        val end = player.duration.takeIf { it != C.TIME_UNSET }
        player.seekTo(if (end != null) target.coerceAtMost(end) else target)
    }
    return PlaybackControls(
        play = ::play,
        pause = ::pause,
        togglePlayPause = { if (player?.playWhenReady == true) pause() else play() },
        seekForward = { seekBy(MUSIC_SEEK_STEP_MS) },
        seekBack = { seekBy(-MUSIC_SEEK_STEP_MS) },
        seekTo = { positionMs -> player?.seekTo((positionMs - offsetMs).coerceAtLeast(0L)) },
        next = next,
        previous = {
            when (previousButtonAction(offsetMs + (player?.currentPosition ?: 0L))) {
                PreviousButtonAction.RESTART_CURRENT -> player?.seekTo(0L)
                PreviousButtonAction.PREVIOUS_TRACK -> previousTrack()
            }
        },
    )
}

/**
 * The remote's media buttons while music sits in the mini player: the Activity
 * offers every key here first. Null [controls] means nothing to control, and
 * every other key, Select and the D-pad included, is left alone.
 */
internal class MiniPlayerKeys {
    var controls: PlaybackControls? = null

    fun dispatch(event: KeyEvent): Boolean {
        val controls = controls ?: return false
        val action = when (remotePlaybackAction(event.keyCode)) {
            RemotePlaybackAction.TOGGLE_PLAY_PAUSE -> controls.togglePlayPause
            RemotePlaybackAction.PLAY -> controls.play
            RemotePlaybackAction.PAUSE -> controls.pause
            RemotePlaybackAction.SEEK_FORWARD -> controls.seekForward
            RemotePlaybackAction.SEEK_BACK -> controls.seekBack
            RemotePlaybackAction.SHOW_CONTROLS, null -> return false
        }
        // The key-up is taken too, so it cannot act on whatever has focus.
        if (event.action == KeyEvent.ACTION_DOWN) action()
        return true
    }
}
