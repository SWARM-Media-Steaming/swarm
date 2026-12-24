package app.swarm.tv.app

import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Tracks
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import app.swarm.tv.app.ui.screens.playbackErrorContext
import app.swarm.tv.app.ui.screens.playbackHttpResponseCode
import app.swarm.tv.app.ui.screens.shouldRecoverExpiredPlaybackSession

/** The handoff that has music on hold for a preview, if any. */
private var musicOnHold: MusicPreviewHandoff? = null

/**
 * The one way SWARM builds a player: Media3 handles audio focus, so SWARM is
 * never heard over another app (#691). [contentType] is
 * [C.AUDIO_CONTENT_TYPE_MOVIE] or [C.AUDIO_CONTENT_TYPE_MUSIC].
 *
 * Two things Media3 leaves to the app are added here. It keeps focus while
 * paused, so a pause gives it up; the next play asks again. A stream with no
 * sound never holds it, so a silent preview does not interrupt other apps.
 */
internal fun ExoPlayer.Builder.buildWithAudioFocus(contentType: Int): ExoPlayer {
    val attributes = AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(contentType).build()
    val player = build()
    player.setAudioAttributes(attributes, true)
    player.addListener(object : Player.Listener {
        private var silent = false

        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
            if (playWhenReady) {
                if (!silent) musicOnHold?.onSoundTakenBySwarm()
                return
            }
            if (reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS) musicOnHold?.cancel()
            if (!silent) {
                // Media3 has no "abandon" call: switching its handling off
                // releases focus, and switching it back on while paused
                // requests nothing.
                player.setAudioAttributes(attributes, false)
                player.setAudioAttributes(attributes, true)
            }
        }

        override fun onTracksChanged(tracks: Tracks) {
            val nowSilent = !tracks.isEmpty && !tracks.isTypeSelected(C.TRACK_TYPE_AUDIO)
            // Only on a change: setting the attributes again asks for focus
            // again, which would cut short another app's brief hold on it.
            if (nowSilent == silent) return
            silent = nowSilent
            player.setAudioAttributes(attributes, !silent)
        }
    })
    return player
}

/**
 * Whether this player is meant to be heard now: it is not paused, and no other
 * app has borrowed the sound. While it is not, nothing the server does may
 * start something else that would take the sound.
 */
internal val Player.mayBeHeard: Boolean
    get() = playWhenReady && playbackSuppressionReason == Player.PLAYBACK_SUPPRESSION_REASON_NONE

/**
 * Runs [moveOn] once each time this player reaches the end. Media3 also ends a
 * paused stream when the server has no more of it, and what [moveOn] starts
 * plays by itself. So it then waits until the viewer presses play, or the app
 * that borrowed the sound is done; going back into the stream calls it off.
 */
internal fun Player.onEndedWhenHeard(moveOn: () -> Unit) {
    addListener(object : Player.Listener {
        private var ended = false

        override fun onEvents(player: Player, events: Player.Events) {
            if (events.contains(Player.EVENT_PLAYBACK_STATE_CHANGED)) {
                ended = player.playbackState == Player.STATE_ENDED
            }
            if (!ended || !player.mayBeHeard) return
            ended = false
            moveOn()
        }
    })
}

/**
 * Handles an [error] that means the server no longer knows this stream, which
 * only a new session can heal. Returns false for any other error.
 *
 * The new session starts playing by itself and takes the sound. So [reopen]
 * runs at once only if this player is meant to be heard now, or if the caller
 * has the new session open paused ([opensPaused]). Otherwise it waits until the
 * viewer presses play, or the app that borrowed the sound is done.
 */
internal fun Player.reopenIfExpired(
    error: PlaybackException,
    opensPaused: Boolean = false,
    reopen: (context: String) -> Unit,
): Boolean {
    if (!shouldRecoverExpiredPlaybackSession(error.errorCode, playbackHttpResponseCode(error))) return false
    val context = playbackErrorContext(error, this)
    if (opensPaused || mayBeHeard) {
        reopen(context)
        return true
    }
    addListener(object : Player.Listener {
        override fun onEvents(player: Player, events: Player.Events) {
            if (!player.mayBeHeard) return
            removeListener(this)
            reopen(context)
        }
    })
    return true
}

/**
 * Whether a closing preview must stay for the music it interrupted, because
 * another app has only borrowed the sound. [MusicPreviewHandoff] then releases
 * it; otherwise the caller does.
 */
internal fun ExoPlayer.staysForMusicOnHold(): Boolean {
    if (musicOnHold?.waitWith(this) != true) return false
    // Not stop(): that would give up its place in line for the sound.
    clearMediaItems()
    return true
}

/**
 * Pauses minimized music while a preview is up and resumes it afterwards,
 * unless another app took the sound in the meantime.
 *
 * If another app only borrowed the sound, the music waits until it is free.
 * Android tells that only to the player that lost the sound, and asking again
 * would take it back early, so that player is kept until then ([waiting]).
 */
internal class MusicPreviewHandoff {
    private var music: ExoPlayer? = null
    private var previewActive = false

    /** The silenced player that hears when the sound is free again: a closed
     * preview, or the music itself if it was silenced before the preview. */
    private var waiting: ExoPlayer? = null

    private val soundBack = object : Player.Listener {
        override fun onPlaybackSuppressionReasonChanged(playbackSuppressionReason: Int) {
            val waited = waiting ?: return
            // Paused meanwhile, by the viewer or by leaving the app.
            if (!waited.playWhenReady) return cancel()
            val isMusic = waited === music
            waiting = null
            if (isMusic && previewActive) waited.pause()
            // The music asks for the sound before the preview lets go of it.
            resumeIfFree()
            if (isMusic) waited.removeListener(this) else waited.release()
        }
    }

    fun update(music: ExoPlayer, previewActive: Boolean) {
        this.previewActive = previewActive
        // playWhenReady, not isPlaying: music that is still buffering would
        // otherwise lose focus to the preview and stay paused.
        if (previewActive && music.playWhenReady && music.playbackState != Player.STATE_ENDED) {
            this.music = music
            musicOnHold = this
            if (!waitWith(music)) music.pause()
        }
        resumeIfFree()
    }

    /** Forgets the music on hold: it no longer resumes by itself. */
    fun cancel() {
        stopWaiting()
        music = null
        if (musicOnHold === this) musicOnHold = null
    }

    /** Keeps [player] until the sound is free, if another app borrowed it. */
    @androidx.annotation.OptIn(UnstableApi::class)
    fun waitWith(player: ExoPlayer): Boolean {
        if (waiting === player) return true
        if (player.isReleased ||
            player.playbackSuppressionReason != Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS
        ) {
            return false
        }
        waiting = player
        player.addListener(soundBack)
        return true
    }

    /** Another preview, or the viewer pressing play, ends the wait. */
    fun onSoundTakenBySwarm() {
        if (!previewActive) return cancel()
        val musicWaited = waiting != null && waiting === music
        stopWaiting()
        if (musicWaited) music?.pause()
    }

    private fun stopWaiting() {
        val waited = waiting ?: return
        waiting = null
        if (waited === music) waited.removeListener(soundBack) else waited.release()
    }

    private fun resumeIfFree() {
        if (previewActive || waiting != null) return
        val held = music ?: return
        cancel()
        held.play()
    }
}
