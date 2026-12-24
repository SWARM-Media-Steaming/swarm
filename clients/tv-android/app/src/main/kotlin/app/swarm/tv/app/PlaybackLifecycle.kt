package app.swarm.tv.app

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberUpdatedState
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.media3.common.Player
import kotlin.math.roundToLong

/**
 * A saved position as a player seek target. Rounded, not truncated: seconds
 * made from a millisecond position can multiply back to just under it
 * (513.122 * 1000 = 513121.999...), which resumed 1 ms early.
 */
internal fun resumePositionMs(positionSecs: Double): Long = (positionSecs * 1000).roundToLong()

/**
 * Silences a local Media3 player as soon as the Activity loses the foreground,
 * or the HDMI output is removed (see [OnHdmiOutputRemoved]). Home and Power are
 * system-owned keys on Fire TV, so ON_PAUSE is the first reliable app callback
 * for both actions and arrives before ON_STOP. Every player uses this.
 * Nothing here resumes playback: that takes a press of play.
 */
@Composable
internal fun PausePlayerWhenAppBackgrounded(
    player: Player?,
    onBackgrounded: (() -> Unit)? = null,
) {
    val lifecycleOwner = LocalLifecycleOwner.current
    val latestOnBackgrounded = rememberUpdatedState(onBackgrounded)
    OnHdmiOutputRemoved(enabled = player != null) {
        latestOnBackgrounded.value?.invoke()
        player?.pause()
    }
    DisposableEffect(lifecycleOwner, player) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) {
                // Snapshot while the player and its episode identity are
                // still live. stopAllStreaming removes the Player UiState on
                // this same lifecycle event, and a killed Activity is not
                // guaranteed to reach Compose disposal afterward.
                latestOnBackgrounded.value?.invoke()
                player?.pause()
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
}

/**
 * Inline previews include audio, so music in the minimized bar pauses while
 * one plays and resumes afterwards; two soundtracks are never mixed. The
 * caller holds [pausedForPreview] so it can withdraw the resume (HDMI removed).
 */
@Composable
internal fun PauseMusicForPreview(
    player: Player?,
    previewSessionId: String?,
    pausedForPreview: Boolean,
    onPausedForPreviewChange: (Boolean) -> Unit,
) {
    LaunchedEffect(player, previewSessionId) {
        // playWhenReady, not isPlaying: a song that is buffering right now
        // would otherwise carry on over the preview once it has data.
        if (previewSessionId != null && player?.playWhenReady == true) {
            onPausedForPreviewChange(true)
            player.pause()
        } else if (previewSessionId == null && pausedForPreview) {
            onPausedForPreviewChange(false)
            player?.play()
        }
    }
}
