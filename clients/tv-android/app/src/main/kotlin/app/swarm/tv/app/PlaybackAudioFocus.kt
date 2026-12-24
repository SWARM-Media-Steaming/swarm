package app.swarm.tv.app

import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.Tracks
import androidx.media3.exoplayer.ExoPlayer

/** How often any SWARM player was stopped, or refused, by audio focus. */
private var audioFocusStops = 0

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
            if (playWhenReady) return
            if (reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS) audioFocusStops++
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

/** Pauses minimized music while a preview is up and restores it afterwards,
 * unless another app took the sound in the meantime. */
internal class MusicPreviewHandoff {
    private var stopsWhenPaused: Int? = null

    fun update(music: Player, previewActive: Boolean) {
        val pausedAt = stopsWhenPaused
        if (previewActive) {
            // playWhenReady, not isPlaying: music that is still buffering
            // would otherwise lose focus to the preview and stay paused.
            if (music.playWhenReady && music.playbackState != Player.STATE_ENDED) {
                stopsWhenPaused = audioFocusStops
                music.pause()
            }
        } else if (pausedAt != null) {
            stopsWhenPaused = null
            if (pausedAt == audioFocusStops) music.play()
        }
    }
}
