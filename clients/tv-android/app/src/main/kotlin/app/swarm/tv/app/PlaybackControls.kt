package app.swarm.tv.app

import android.view.KeyEvent
import app.swarm.tv.app.ui.screens.RemotePlaybackAction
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
