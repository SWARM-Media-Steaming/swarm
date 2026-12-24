package app.swarm.tv.app

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberUpdatedState
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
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
 * caller holds [handoff] so it can withdraw the resume (HDMI removed, app
 * left); it also keeps the music paused if another app took the sound (#691).
 */
@Composable
internal fun PauseMusicForPreview(
    player: ExoPlayer?,
    previewSessionId: String?,
    handoff: MusicPreviewHandoff,
) {
    DisposableEffect(player, handoff) {
        val listener = object : Player.Listener {
            override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                if (!playWhenReady && reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS) {
                    handoff.onMusicSoundLost(forGood = true)
                }
            }

            override fun onPlaybackSuppressionReasonChanged(playbackSuppressionReason: Int) {
                if (player?.isSoundBorrowed == true) handoff.onMusicSoundLost(forGood = false)
            }
        }
        player?.addListener(listener)
        onDispose { player?.removeListener(listener) }
    }
    LaunchedEffect(player, previewSessionId) {
        player?.let { handoff.update(it, previewActive = previewSessionId != null) }
    }
}
