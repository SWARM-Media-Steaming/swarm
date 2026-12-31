package app.swarm.tv.app

import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Tracks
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
 *
 * It is also where [FrozenPlayers] learns of every player.
 */
internal fun ExoPlayer.Builder.buildWithAudioFocus(contentType: Int): ExoPlayer {
    val attributes = AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(contentType).build()
    val player = build()
    FrozenPlayers.watch(player)
    player.setAudioAttributes(attributes, true)
    player.addListener(object : Player.Listener {
        private var silent = false

        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
            if (playWhenReady) {
                if (!player.hasNoSound) musicOnHold?.onSoundTaken(player)
                return
            }
            if (reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS) musicOnHold?.onSoundLost(player)
            if (musicOnHold?.keepsSound(player) != true) player.giveUpSound()
        }

        override fun onPlaybackSuppressionReasonChanged(playbackSuppressionReason: Int) {
            musicOnHold?.onSoundBorrowedOrFree(player)
        }

        override fun onTracksChanged(tracks: Tracks) {
            // Only on a change: setting the attributes again asks for focus
            // again, which would cut short another app's brief hold on it.
            if (player.hasNoSound == silent) return
            silent = player.hasNoSound
            player.setAudioAttributes(attributes, !silent)
        }
    })
    return player
}

private val Player.hasNoSound: Boolean
    get() = !currentTracks.isEmpty && !currentTracks.isTypeSelected(C.TRACK_TYPE_AUDIO)

/** Another app has the sound for a moment. */
internal val Player.isSoundBorrowed: Boolean
    get() = playbackSuppressionReason == Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS

/**
 * Releases the focus of a paused player. Media3 has no "abandon" call:
 * switching its handling off releases focus, and switching it back on while
 * paused requests nothing.
 */
private fun ExoPlayer.giveUpSound() {
    if (hasNoSound) return
    val attributes = audioAttributes
    setAudioAttributes(attributes, false)
    setAudioAttributes(attributes, true)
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
 * Whether a closing preview must stay for the music it interrupted, because it
 * is the player that hears if another app takes the sound.
 * [MusicPreviewHandoff] then releases it; otherwise the caller does.
 */
internal fun ExoPlayer.staysForMusicOnHold(): Boolean {
    if (musicOnHold?.keepClosed(this) != true) return false
    // Not stop(): that would release focus.
    clearMediaItems()
    return true
}

/**
 * Pauses minimized music while a preview is up and resumes it afterwards,
 * unless another app took the sound in the meantime. If another app only
 * borrowed it, the music waits until it is free.
 *
 * Android tells this only to a player that holds focus. So as long as the music
 * is on hold, one player always does ([keeper]), even if it is paused or
 * closed: the music itself at first, because a preview may still be loading or
 * have no sound, and then the last preview that started with sound.
 *
 * [onSoundLost] runs when another app takes the sound (`forGood`) or borrows it
 * while no preview is being heard. A preview may still be on its way then, and
 * would take the sound back by starting, so the caller drops it.
 */
internal class MusicPreviewHandoff(private val onSoundLost: (forGood: Boolean) -> Unit = {}) {
    private var music: ExoPlayer? = null
    private var previewActive = false
    private var keeper: ExoPlayer? = null

    /** Whether [keeper] is a preview that closed, which is released here. */
    private var keeperClosed = false

    fun update(music: ExoPlayer, previewActive: Boolean) {
        this.previewActive = previewActive
        // playWhenReady, not isPlaying: music that is still buffering would
        // otherwise lose focus to the preview and stay paused.
        if (previewActive && music.playWhenReady && music.playbackState != Player.STATE_ENDED) {
            this.music = music
            musicOnHold = this
            changeKeeper(music)
            music.pause()
        }
        resumeIfFree()
    }

    /** Forgets the music on hold: it no longer resumes by itself. */
    fun cancel() {
        if (musicOnHold === this) musicOnHold = null
        music = null
        changeKeeper(null)
    }

    fun resumeIfFree() {
        if (previewActive) return
        if (keeper?.isSoundBorrowed == true) return
        // The music asks for the sound before the preview lets go of it.
        music?.play()
        cancel()
    }

    fun keepsSound(player: ExoPlayer): Boolean = keeper === player

    fun keepClosed(preview: ExoPlayer): Boolean {
        if (keeper !== preview) return false
        keeperClosed = true
        return true
    }

    /** [player] started: a preview, or something the viewer chose to play. */
    fun onSoundTaken(player: ExoPlayer) {
        if (player === music || !previewActive) return cancel()
        if (player !== keeper) changeKeeper(player)
    }

    /** Losing it to SWARM's own next [keeper] does not count. */
    fun onSoundLost(player: ExoPlayer) {
        if (player !== keeper) return
        cancel()
        onSoundLost(true)
    }

    fun onSoundBorrowedOrFree(player: ExoPlayer) {
        // A preview that is being heard carries on by itself afterwards.
        val previewHeard = keeper !== music && !keeperClosed
        if (previewActive && player === keeper && !previewHeard && player.isSoundBorrowed) onSoundLost(false)
        resumeIfFree()
    }

    /** The music lost the sound. While it is on hold, [keeper] is what counts. */
    fun onMusicSoundLost(forGood: Boolean) {
        if (music == null) onSoundLost(forGood)
    }

    private fun changeKeeper(player: ExoPlayer?) {
        val previous = keeper
        val previousClosed = keeperClosed
        keeper = player
        keeperClosed = false
        when {
            previous == null || previous === player -> Unit
            previousClosed -> previous.release()
            !previous.playWhenReady -> previous.giveUpSound()
        }
    }
}
