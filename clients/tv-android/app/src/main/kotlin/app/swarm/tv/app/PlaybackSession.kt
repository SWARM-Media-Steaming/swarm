@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package app.swarm.tv.app

import android.content.Context
import android.net.Uri
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.media3.common.C
import androidx.media3.common.ForwardingPlayer
import androidx.media3.common.ForwardingSimpleBasePlayer
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.Tracks
import androidx.media3.datasource.DataSourceBitmapLoader
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.exoplayer.source.ForwardingTimeline
import androidx.media3.session.CacheBitmapLoader
import androidx.media3.session.MediaSession
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.net.URL
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** What the system is told is playing. */
internal data class NowPlaying(
    val title: String,
    val artist: String?,
    val album: String?,
    /** The cover's local address. Only the picture itself is ever published. */
    val artworkUrl: String?,
    /** Where the player's own position 0 falls in the film or song. */
    val positionOffsetMs: Long = 0L,
    /** The real runtime, if the catalog knows it. */
    val durationMs: Long? = null,
)

private const val MAX_COVER_BYTES = 512 * 1024

/** A few kilobytes can unpack to hundreds of megabytes, so the picture has its own limit. */
private const val MAX_COVER_SIDE = 512

/**
 * Registers [player] with the system while it plays, which is how voice commands
 * ("Alexa, pause") and system controls reach it. The session goes when playback
 * ends, the app loses the front, or the player closes: nothing here can bring
 * playback back behind the viewer's back.
 */
@Composable
internal fun PublishPlaybackSession(player: Player?, nowPlaying: NowPlaying?, controls: PlaybackControls) {
    val context = LocalContext.current.applicationContext
    val latestNowPlaying = rememberUpdatedState(nowPlaying)
    val latestControls = rememberUpdatedState(controls)
    val session = remember(player) {
        player?.let { PlaybackSession(context, it, { latestNowPlaying.value }, { latestControls.value }) }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(session, lifecycle) {
        // Adding the observer replays the events up to the present state.
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) session?.inFront = true
            if (event == Lifecycle.Event.ON_PAUSE) session?.inFront = false
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            session?.close()
        }
    }
    LaunchedEffect(session, nowPlaying, controls.next != null, controls.previous != null) { session?.refresh() }
    LaunchedEffect(session, nowPlaying?.artworkUrl) {
        val url = nowPlaying?.artworkUrl ?: return@LaunchedEffect
        val cover = withContext(Dispatchers.IO) {
            runCatching { URL(url).openStream().use { it.readAtMost(MAX_COVER_BYTES) } }.getOrNull()
        }
        session?.showCover(url, cover)
    }
}

/** At most one system session, around one player. Main thread only. */
internal class PlaybackSession(
    private val context: Context,
    private val player: Player,
    nowPlaying: () -> NowPlaying?,
    controls: () -> PlaybackControls,
) {
    private val published = Published(player, nowPlaying, controls)
    private var session: MediaSession? = null
    private var closed = false

    var inFront = false
        set(value) {
            field = value
            update()
        }

    private val listener = object : Player.Listener {
        override fun onPlaybackStateChanged(playbackState: Int) = update()
    }

    init {
        player.addListener(listener)
    }

    fun refresh() = published.refresh()

    fun showCover(url: String, cover: ByteArray?) {
        published.cover = cover?.let { url to it }
        published.refresh()
    }

    fun close() {
        closed = true
        player.removeListener(listener)
        update()
    }

    private fun update() {
        val wanted = !closed && inFront && player.playbackState != Player.STATE_ENDED
        if (wanted && session == null) {
            // One at a time: a screen handing over to the next may overlap.
            current?.release()
            // Ids must be unique among sessions not yet released.
            session = MediaSession.Builder(context, published)
                .setId("swarm-${nextId.incrementAndGet()}")
                .setBitmapLoader(coverLoader(context))
                .build()
                .also { current = it }
        } else if (!wanted) {
            session?.let {
                if (current === it) current = null
                it.release()
            }
            session = null
        }
    }

    companion object {
        private val nextId = AtomicInteger()

        /** The session the system can see now, if any. */
        var current: MediaSession? = null
            private set
    }
}

/**
 * The player as the system sees it: title and picture but never an address,
 * which is local and serves the media to any app that asks, and no command but
 * the transport ones, each answered by the same code as the remote's buttons.
 */
private class Published(
    player: Player,
    private val nowPlaying: () -> NowPlaying?,
    private val controls: () -> PlaybackControls,
) : ForwardingSimpleBasePlayer(Settled(player)) {
    private val source = player
    var cover: Pair<String, ByteArray>? = null

    fun refresh() = invalidateState()

    override fun getState(): State {
        val state = super.getState()
        val now = nowPlaying()
        val metadata = MediaMetadata.Builder()
            .setTitle(now?.title)
            .setArtist(now?.artist)
            .setAlbumTitle(now?.album)
            .apply {
                // Never the previous song's picture.
                cover?.takeIf { it.first == now?.artworkUrl }
                    ?.let { setArtworkData(it.second, MediaMetadata.PICTURE_TYPE_FRONT_COVER) }
            }
            .build()
        val commands = Player.Commands.Builder().addAll(
            Player.COMMAND_PLAY_PAUSE,
            Player.COMMAND_STOP,
            Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM,
            Player.COMMAND_SEEK_BACK,
            Player.COMMAND_SEEK_FORWARD,
            Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
            Player.COMMAND_GET_TIMELINE,
            Player.COMMAND_GET_METADATA,
        )
        val actions = controls()
        if (actions.next != null) commands.addAll(Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM)
        if (actions.previous != null) {
            commands.addAll(Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM)
        }
        val offset = now?.positionOffsetMs ?: 0L
        return state.buildUpon()
            .setAvailableCommands(commands.build())
            .setPlaylist(Public(state.timeline, metadata, now?.durationMs), Tracks.EMPTY, metadata)
            .setContentPositionMs { offset + source.currentPosition }
            .setContentBufferedPositionMs { offset + source.bufferedPosition }
            // An error's text can name what failed to load.
            .setPlayerError(null)
            .build()
    }

    override fun handleSetPlayWhenReady(playWhenReady: Boolean): ListenableFuture<*> =
        done { if (playWhenReady) controls().play() else controls().pause() }

    override fun handleStop(): ListenableFuture<*> = done { controls().pause() }

    override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int): ListenableFuture<*> = done {
        val actions = controls()
        when (seekCommand) {
            Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> actions.next?.invoke()
            Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> actions.previous?.invoke()
            Player.COMMAND_SEEK_FORWARD -> actions.seekForward()
            Player.COMMAND_SEEK_BACK -> actions.seekBack()
            else -> if (positionMs != C.TIME_UNSET) actions.seekTo(positionMs.coerceAtLeast(0L))
        }
    }

    private fun done(action: () -> Unit): ListenableFuture<*> {
        action()
        return Futures.immediateVoidFuture()
    }

    /**
     * ExoPlayer still says it is loading for a moment after it was stopped. What
     * the system is shown is checked, and refuses that with an exception.
     */
    private class Settled(player: Player) : ForwardingPlayer(player) {
        override fun isLoading(): Boolean =
            super.isLoading() && playbackState != Player.STATE_IDLE && playbackState != Player.STATE_ENDED
    }

    /** The timeline with every item's address, manifest and own metadata replaced. */
    private class Public(
        timeline: Timeline,
        private val metadata: MediaMetadata,
        // Not "durationMs": below, that name is the window's own.
        private val realDurationMs: Long?,
    ) : ForwardingTimeline(timeline) {
        override fun getWindow(windowIndex: Int, window: Window, defaultPositionProjectionUs: Long): Window =
            super.getWindow(windowIndex, window, defaultPositionProjectionUs).apply {
                mediaItem = MediaItem.Builder().setMediaId("swarm-$windowIndex").setUri(null as Uri?)
                    .setMediaMetadata(metadata).build()
                // An HLS manifest names its own address as well.
                manifest = null
                realDurationMs?.let { durationUs = it * 1000L }
            }
    }
}

/** Shrinks a cover while decoding it. The session's own loader unpacks it at full size. */
private fun coverLoader(context: Context) = CacheBitmapLoader(
    DataSourceBitmapLoader(
        checkNotNull(DataSourceBitmapLoader.DEFAULT_EXECUTOR_SERVICE.get()),
        DefaultDataSource.Factory(context),
        /* options = */ null,
        MAX_COVER_SIDE,
    ),
)

private fun InputStream.readAtMost(limit: Int): ByteArray? {
    val kept = ByteArrayOutputStream()
    val buffer = ByteArray(16 * 1024)
    while (true) {
        val read = read(buffer)
        if (read < 0) return kept.toByteArray().takeIf { it.isNotEmpty() }
        if (kept.size() + read > limit) return null
        kept.write(buffer, 0, read)
    }
}
