/** Music, which goes on with the screen locked and is controlled from there. */
@file:OptIn(UnstableApi::class)

package app.swarm.mobile.playback

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.ForwardingPlayer
import androidx.media3.common.ForwardingSimpleBasePlayer
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.source.ForwardingTimeline
import androidx.media3.session.DefaultMediaNotificationProvider
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import app.swarm.mobile.platform.PlayerEvent
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.shared.R
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import java.net.URL
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** A cover for the lock screen is a small picture. Anything larger isn't one, and couldn't be shared anyway. */
private const val MAX_COVER_BYTES = 512 * 1024

class MusicEngine(context: Context, scope: CoroutineScope) : ExoEngine(context, scope, C.AUDIO_CONTENT_TYPE_MUSIC) {
    /** Between two songs: nothing is loaded, but music hasn't stopped. */
    private var changingSong = false

    private val controls: Controls by lazy(LazyThreadSafetyMode.NONE) { Controls(Settled(player)) }

    override fun load(item: PlayerItem, startMs: Long, play: Boolean) {
        super.load(item, startMs, play)
        changingSong = false
        MusicService.start(appContext, controls)
        item.artworkUrl?.let { showCover(item.sessionId, it) }
    }

    /** The system may have ended the service while the music was paused, or the app was swiped away. */
    override fun play() {
        MusicService.start(appContext, controls)
        super.play()
    }

    override fun queueNext(item: PlayerItem?) {
        super.queueNext(item)
        item?.artworkUrl?.let { showCover(item.sessionId, it) }
    }

    override fun stop(comingBack: Boolean) {
        changingSong = comingBack && player.playWhenReady
        super.stop(comingBack)
        controls.refresh()
        if (!comingBack) MusicService.stop(appContext)
    }

    /**
     * The picture itself goes with the song, never its address: the address
     * holds this launch's secret, and other apps can read what is playing.
     */
    private fun showCover(sessionId: String, url: String) {
        scope.launch {
            val cover = withContext(Dispatchers.IO) {
                runCatching { URL(url).openStream().use { it.readNBytesOrNull(MAX_COVER_BYTES) } }.getOrNull()
            } ?: return@launch
            val index = (0 until player.mediaItemCount).firstOrNull { player.getMediaItemAt(it).mediaId == sessionId } ?: return@launch
            val item = player.getMediaItemAt(index)
            val described = item.mediaMetadata.buildUpon().setArtworkData(cover, MediaMetadata.PICTURE_TYPE_FRONT_COVER).build()
            player.replaceMediaItem(index, item.buildUpon().setMediaMetadata(described).build())
        }
    }

    /**
     * ExoPlayer still says it is loading for a moment after it was stopped.
     * What the system is shown is checked, and refuses that with an exception.
     */
    private class Settled(player: Player) : ForwardingPlayer(player) {
        override fun isLoading(): Boolean =
            super.isLoading() && playbackState != Player.STATE_IDLE && playbackState != Player.STATE_ENDED
    }

    /**
     * The songs without their addresses, which hold this launch's secret. Media3
     * tells the system the address of the playing song, where any app allowed to
     * read notifications can see it.
     */
    private class WithoutAddresses(songs: Timeline) : ForwardingTimeline(songs) {
        override fun getWindow(windowIndex: Int, window: Window, defaultPositionProjectionUs: Long): Window =
            super.getWindow(windowIndex, window, defaultPositionProjectionUs).apply {
                mediaItem = mediaItem.buildUpon().setUri(null as Uri?).build()
                // An HLS manifest names its own address as well.
                manifest = null
            }
    }

    /** What the system sees. Next and previous are this app's to answer: the player only holds one or two songs. */
    private inner class Controls(player: Player) : ForwardingSimpleBasePlayer(player) {
        fun refresh() = invalidateState()

        override fun getState(): State {
            val state = super.getState()
            val changed = state.buildUpon()
                .setPlaylist(WithoutAddresses(state.timeline), state.currentTracks, state.currentMetadata)
                .setAvailableCommands(
                    state.availableCommands.buildUpon().addAll(COMMAND_SEEK_TO_NEXT, COMMAND_SEEK_TO_PREVIOUS).build(),
                )
            // Reporting a stop here would let the system end the app's right to play in the background.
            if (changingSong && state.playbackState == STATE_IDLE && !state.timeline.isEmpty) {
                changed.setPlayerError(null)
                    .setPlaybackState(STATE_BUFFERING)
                    .setPlayWhenReady(true, PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
            }
            return changed.build()
        }

        override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int): ListenableFuture<*> {
            val forward = when (seekCommand) {
                COMMAND_SEEK_TO_NEXT, COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> true
                COMMAND_SEEK_TO_PREVIOUS, COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> false
                else -> return super.handleSeek(mediaItemIndex, positionMs, seekCommand)
            }
            emit(PlayerEvent.SkipRequested(player.currentMediaItem?.mediaId.orEmpty(), forward))
            return Futures.immediateVoidFuture()
        }
    }
}

private fun java.io.InputStream.readNBytesOrNull(limit: Int): ByteArray? {
    val kept = java.io.ByteArrayOutputStream()
    val buffer = ByteArray(16 * 1024)
    while (true) {
        val read = read(buffer)
        if (read < 0) return kept.toByteArray().takeIf { it.isNotEmpty() }
        if (kept.size() + read > limit) return null
        kept.write(buffer, 0, read)
    }
}

/** Keeps the app running while music plays, with its notification and lock screen controls. */
class MusicService : MediaSessionService() {
    override fun onCreate() {
        super.onCreate()
        val notifications = DefaultMediaNotificationProvider.Builder(this).build()
        notifications.setSmallIcon(R.drawable.ic_music)
        setMediaNotificationProvider(notifications)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        // Without a session the app was restarted after music ended with it: there is nothing to show.
        val session = session
        if (session == null) stopSelf() else if (!isSessionAdded(session)) addSession(session)
        return START_NOT_STICKY
    }

    /** Only this app and the system's own controls. Any app can ask. */
    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? =
        session?.takeIf { controllerInfo.isTrusted || controllerInfo.packageName == packageName }

    override fun onDestroy() {
        session?.release()
        session = null
        super.onDestroy()
    }

    companion object {
        private var session: MediaSession? = null

        internal fun start(context: Context, player: Player) {
            if (session == null) {
                val opensApp = context.packageManager.getLaunchIntentForPackage(context.packageName)
                    ?.let { PendingIntent.getActivity(context, 0, it, PendingIntent.FLAG_IMMUTABLE) }
                session = MediaSession.Builder(context, player)
                    .setCallback(OnlyTrusted(context.packageName))
                    .apply { if (opensApp != null) setSessionActivity(opensApp) }
                    .build()
            }
            // Refused when the app isn't in front, in which case the service is already running.
            runCatching { context.startService(Intent(context, MusicService::class.java)) }
        }

        internal fun stop(context: Context) {
            context.stopService(Intent(context, MusicService::class.java))
        }
    }

    private class OnlyTrusted(private val ownPackage: String) : MediaSession.Callback {
        override fun onConnect(session: MediaSession, controller: MediaSession.ControllerInfo): MediaSession.ConnectionResult =
            if (controller.isTrusted || controller.packageName == ownPackage) {
                super.onConnect(session, controller)
            } else {
                MediaSession.ConnectionResult.reject()
            }
    }
}
