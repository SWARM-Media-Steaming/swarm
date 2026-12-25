/** Songs: the queue, shuffle and repeat, and the next song being ready in time. */
package app.swarm.mobile.playback

import app.swarm.mobile.Notices
import app.swarm.mobile.library.ArtKind
import app.swarm.mobile.library.Library
import app.swarm.mobile.platform.PlayerEngine
import app.swarm.mobile.platform.PlayerItem
import app.swarm.tv.app.ui.screens.PreviousButtonAction
import app.swarm.tv.app.ui.screens.previousButtonAction
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.RepeatMode
import app.swarm.tv.core.catalog.ShuffleMode
import app.swarm.tv.core.catalog.displayTitle
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

data class MusicModes(val shuffle: ShuffleMode = ShuffleMode.OFF, val repeat: RepeatMode = RepeatMode.OFF)

/**
 * How long before the end of a song the next one is prepared. Servers drop a
 * session nobody reads for five minutes, so it can't be done at the start.
 */
private const val PREPARE_NEXT_MS = 60_000L

class MusicPlayer(
    private val engine: PlayerEngine,
    private val library: Library,
    private val negotiator: Negotiator,
    notices: Notices,
    private val scope: CoroutineScope,
    private val onStarting: () -> Unit,
) : StreamPlayer.Listener {
    private val player = StreamPlayer(engine, negotiator, notices, scope, ::describe, this)
    val state: StateFlow<StreamState?> = player.state

    private val current = MutableStateFlow(MusicModes())
    val modes: StateFlow<MusicModes> = current.asStateFlow()

    private var queued: Session? = null
    private var queueing: Job? = null

    fun play(entry: MergedEntry) {
        onStarting()
        start(entry)
    }

    private fun start(entry: MergedEntry) {
        dropQueued()
        player.open(entry, startMs = 0)
    }

    fun togglePlay() = player.togglePlay()
    fun retry() = player.retry()
    fun seekTo(positionMs: Long) = player.seekTo(positionMs)

    fun next() {
        val now = state.value ?: return
        following(now.entry)?.let(::start)
    }

    fun previous() {
        val now = state.value ?: return
        val before = CatalogGrouping.previousTrack(now.entry, library.view.value.artists, current.value.repeat)
        if (before == null || previousButtonAction(now.positionMs) == PreviousButtonAction.RESTART_CURRENT) {
            player.seekTo(0)
        } else {
            start(before)
        }
    }

    fun toggleShuffle() = changeModes { it.copy(shuffle = it.shuffle.next()) }

    fun toggleRepeat() = changeModes { it.copy(repeat = it.repeat.next()) }

    private fun changeModes(change: (MusicModes) -> MusicModes) {
        current.value = change(current.value)
        engine.repeatCurrent(current.value.repeat == RepeatMode.ONE)
        // What was lined up may no longer be what comes next.
        dropQueued()
    }

    fun close() {
        if (state.value == null) return
        dropQueued()
        player.close()
    }

    private fun following(entry: MergedEntry): MergedEntry? =
        CatalogGrouping.nextTrack(entry, library.view.value.artists, current.value.shuffle, current.value.repeat)

    override fun onOpened(session: Session) = engine.repeatCurrent(current.value.repeat == RepeatMode.ONE)

    override fun onProgress(state: StreamState) {
        val duration = state.durationMs ?: return
        val nearEnd = duration - state.positionMs <= PREPARE_NEXT_MS
        if (!nearEnd || !state.playing || queued != null || queueing != null) return
        if (current.value.repeat == RepeatMode.ONE) return
        val next = following(state.entry) ?: return
        queueing = scope.launch {
            val session = try {
                negotiator.open(next, startMs = 0)
            } catch (error: PlaybackUnavailable) {
                // It is tried once more, and explained if need be, when the song ends.
                return@launch
            }
            queued = session
            engine.queueNext(describe(session))
        }
    }

    override fun onAdvanced() {
        val next = queued ?: return
        queued = null
        queueing = null
        player.continueWith(next)
    }

    override fun onEnded(state: StreamState) {
        val next = following(state.entry)
        if (next == null) close() else start(next)
    }

    override fun onSkipRequested(forward: Boolean) = if (forward) next() else previous()

    private fun dropQueued() {
        queueing?.cancel()
        queueing = null
        engine.queueNext(null)
        queued?.let(negotiator::release)
        queued = null
    }

    private fun describe(session: Session) = PlayerItem(
        sessionId = session.id,
        url = session.source.url,
        hls = session.hls,
        maxBitrate = session.source.maxBitrate,
        title = session.entry.entry.displayTitle(),
        subtitle = session.entry.entry.artist,
        artworkUrl = library.artwork(session.entry, ArtKind.COVER)?.url,
    )
}
