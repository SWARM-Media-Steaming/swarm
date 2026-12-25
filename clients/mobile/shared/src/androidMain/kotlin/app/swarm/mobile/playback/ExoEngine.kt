/** [PlayerEngine] on Media3, reading from the loopback proxy the way the Fire TV app does. */
@file:OptIn(UnstableApi::class)

package app.swarm.mobile.playback

import android.content.Context
import android.net.Uri
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.Tracks
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.source.LoadEventInfo
import androidx.media3.exoplayer.source.MediaLoadData
import app.swarm.mobile.platform.PlayerEngine
import app.swarm.mobile.platform.PlayerEvent
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.platform.PlayerStatus
import app.swarm.mobile.platform.TrackChoice
import app.swarm.tv.app.ui.screens.INTRO_POSITION_POLL_MS
import app.swarm.tv.app.ui.screens.PlaybackOutageTracker
import app.swarm.tv.app.ui.screens.audioTrackLabel
import app.swarm.tv.app.ui.screens.distinctAudioLabels
import app.swarm.tv.app.ui.screens.isServerOfflineLoadError
import app.swarm.tv.app.ui.screens.loopbackLoadControl
import app.swarm.tv.app.ui.screens.playbackErrorContext
import app.swarm.tv.app.ui.screens.playbackHttpResponseCode
import app.swarm.tv.app.ui.screens.playbackTrackSelector
import app.swarm.tv.app.ui.screens.serverOfflineMediaSourceFactory
import app.swarm.tv.app.ui.screens.shouldRecoverExpiredPlaybackSession
import app.swarm.tv.app.ui.screens.subtitleTrackLabel
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/** English first, as on Fire TV. */
private val USUAL_LANGUAGES = listOf("en", "eng")

open class ExoEngine(
    context: Context,
    protected val scope: CoroutineScope,
    private val contentType: Int,
) : PlayerEngine {
    protected val appContext: Context = context.applicationContext
    private val current = MutableStateFlow(PlayerStatus())
    override val status: StateFlow<PlayerStatus> = current.asStateFlow()
    private val happened = MutableSharedFlow<PlayerEvent>(extraBufferCapacity = 16)
    override val events: SharedFlow<PlayerEvent> = happened.asSharedFlow()

    private val outage = PlaybackOutageTracker()
    private var polling: Job? = null

    /** Made for the first thing played and kept, so a screen coming and going never touches it. */
    protected val player: ExoPlayer by lazy(LazyThreadSafetyMode.NONE, ::build)

    private fun build(): ExoPlayer = ExoPlayer.Builder(appContext)
        .setTrackSelector(playbackTrackSelector(appContext))
        .setLoadControl(loopbackLoadControl())
        .setMediaSourceFactory(serverOfflineMediaSourceFactory(appContext))
        .build()
        .apply {
            val attributes = AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(contentType).build()
            setAudioAttributes(attributes, /* handleAudioFocus = */ true)
            setHandleAudioBecomingNoisy(true)
            setWakeMode(C.WAKE_MODE_NETWORK)
            addListener(PlayerEvents())
            addAnalyticsListener(LoadEvents())
        }

    protected fun emit(event: PlayerEvent) {
        happened.tryEmit(event)
    }

    private val sessionId: String? get() = player.currentMediaItem?.mediaId

    override fun load(item: PlayerItem, startMs: Long, play: Boolean) {
        outage.onLoadCompleted()
        player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
            .clearOverrides()
            .setPreferredAudioLanguages(*(listOfNotNull(item.audioLanguage) + USUAL_LANGUAGES).toTypedArray())
            .setPreferredTextLanguages(*(listOfNotNull(item.subtitleLanguage) + USUAL_LANGUAGES).toTypedArray())
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, item.subtitleLanguage == null)
            .build()
        player.setMediaItem(mediaItem(item), startMs)
        player.playWhenReady = play
        player.prepare()
        poll()
    }

    protected open fun mediaItem(item: PlayerItem): MediaItem = MediaItem.Builder()
        .setMediaId(item.sessionId)
        .setUri(Uri.parse(item.url))
        .setMimeType(MimeTypes.APPLICATION_M3U8.takeIf { item.hls })
        .setMediaMetadata(MediaMetadata.Builder().setTitle(item.title).setArtist(item.subtitle).build())
        .setSubtitleConfigurations(
            item.subtitles.map { track ->
                MediaItem.SubtitleConfiguration.Builder(Uri.parse(track.path))
                    .setMimeType(MimeTypes.TEXT_VTT)
                    .setLanguage(track.language)
                    .setLabel(track.label)
                    .build()
            },
        )
        .build()

    override fun queueNext(item: PlayerItem?) {
        val from = player.currentMediaItemIndex + 1
        if (from < player.mediaItemCount) player.removeMediaItems(from, player.mediaItemCount)
        if (item != null) player.addMediaItem(mediaItem(item))
    }

    override fun play() = player.play()
    override fun pause() = player.pause()
    override fun seekTo(positionMs: Long) = player.seekTo(positionMs)

    override fun repeatCurrent(repeat: Boolean) {
        player.repeatMode = if (repeat) Player.REPEAT_MODE_ONE else Player.REPEAT_MODE_OFF
    }

    override fun stop(comingBack: Boolean) {
        polling?.cancel()
        player.stop()
        // An item that stays keeps the system's idea of what is playing whole until the next load.
        if (!comingBack) player.clearMediaItems()
        current.value = PlayerStatus()
    }

    override fun selectAudio(id: String) = select(C.TRACK_TYPE_AUDIO, id)

    override fun selectSubtitles(id: String?) {
        val off = id == null
        player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
            .clearOverridesOfType(C.TRACK_TYPE_TEXT)
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, off)
            .build()
        if (id != null) select(C.TRACK_TYPE_TEXT, id)
    }

    private class Track(val group: Tracks.Group, val index: Int) {
        val format get() = group.getTrackFormat(index)
        val id get() = "${group.mediaTrackGroup.id}/$index"
    }

    private fun tracks(type: Int): List<Track> = player.currentTracks.groups
        .filter { it.type == type }
        .flatMap { group -> (0 until group.length).filter(group::isTrackSupported).map { Track(group, it) } }

    private fun select(type: Int, id: String) {
        val track = tracks(type).firstOrNull { it.id == id } ?: return
        player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
            .setOverrideForType(TrackSelectionOverride(track.group.mediaTrackGroup, track.index))
            .build()
    }

    private fun audioChoices(): List<TrackChoice> {
        val tracks = tracks(C.TRACK_TYPE_AUDIO)
        val labels = distinctAudioLabels(tracks.mapIndexed { index, track -> audioTrackLabel(track.format, index) })
        return tracks.zip(labels) { track, label ->
            TrackChoice(track.id, label, track.group.isTrackSelected(track.index), track.format.language)
        }
    }

    private fun subtitleChoices(): List<TrackChoice> = tracks(C.TRACK_TYPE_TEXT).mapIndexed { index, track ->
        TrackChoice(track.id, subtitleTrackLabel(track.format, index), track.group.isTrackSelected(track.index), track.format.language)
    }.distinctBy { it.label.trim().lowercase() }

    /** Positions aren't announced, so they are read while there is something to follow. */
    private fun poll() {
        polling?.cancel()
        polling = scope.launch {
            while (true) {
                publish()
                delay(INTRO_POSITION_POLL_MS)
            }
        }
    }

    private fun publish() {
        val id = sessionId ?: return
        if (player.playbackState == Player.STATE_IDLE) return
        current.value = PlayerStatus(
            sessionId = id,
            positionMs = player.currentPosition,
            durationMs = player.duration,
            // Another app borrowing the sound for a moment pauses this without anyone asking for it.
            playing = player.playWhenReady && player.playbackSuppressionReason == Player.PLAYBACK_SUPPRESSION_REASON_NONE,
            buffering = player.playbackState == Player.STATE_BUFFERING,
            audioTracks = audioChoices(),
            subtitleTracks = subtitleChoices(),
        )
    }

    private fun reportOutage(context: String?) {
        val id = sessionId
        if (context != null && id != null) emit(PlayerEvent.ServerLost(id, context))
    }

    private inner class PlayerEvents : Player.Listener {
        override fun onPlaybackStateChanged(playbackState: Int) {
            publish()
            reportOutage(outage.onPlaybackStateChanged(playbackState))
            if (playbackState == Player.STATE_ENDED) sessionId?.let { emit(PlayerEvent.Ended(it)) }
        }

        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) = publish()
        override fun onTracksChanged(tracks: Tracks) = publish()

        override fun onMediaItemTransition(mediaItem: MediaItem?, reason: Int) {
            if (mediaItem == null || reason != Player.MEDIA_ITEM_TRANSITION_REASON_AUTO) return
            emit(PlayerEvent.Advanced(mediaItem.mediaId))
            // What was played is over: its session is about to be handed back.
            if (player.currentMediaItemIndex > 0) player.removeMediaItems(0, player.currentMediaItemIndex)
        }

        override fun onPlayerError(error: PlaybackException) {
            val id = sessionId ?: return
            emit(
                if (shouldRecoverExpiredPlaybackSession(error.errorCode, playbackHttpResponseCode(error))) {
                    PlayerEvent.SessionExpired(id)
                } else {
                    PlayerEvent.Failed(id, playbackErrorContext(error, player))
                },
            )
        }
    }

    private inner class LoadEvents : AnalyticsListener {
        override fun onLoadError(
            eventTime: AnalyticsListener.EventTime,
            loadEventInfo: LoadEventInfo,
            mediaLoadData: MediaLoadData,
            error: IOException,
            wasCanceled: Boolean,
        ) {
            if (wasCanceled || !isServerOfflineLoadError(error)) return
            reportOutage(outage.onLoadError("${error.javaClass.simpleName}: ${error.message.orEmpty()}", player.playbackState))
        }

        override fun onLoadCompleted(
            eventTime: AnalyticsListener.EventTime,
            loadEventInfo: LoadEventInfo,
            mediaLoadData: MediaLoadData,
        ) = outage.onLoadCompleted()
    }
}
