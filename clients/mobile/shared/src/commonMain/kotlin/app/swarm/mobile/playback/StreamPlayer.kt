/**
 * Plays one title at a time from whichever server can provide it. Video and
 * music both sit on top of this: it owns the server session, so there is one
 * place that opens, replaces, recovers and releases it.
 */
package app.swarm.mobile.playback

import app.swarm.mobile.NoticeKind
import app.swarm.mobile.Notices
import app.swarm.mobile.platform.PlayerEngine
import app.swarm.mobile.platform.PlayerEvent
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.platform.PlayerStatus
import app.swarm.mobile.platform.TrackChoice
import app.swarm.tv.app.ui.screens.TIME_UNSET_MS
import app.swarm.tv.app.ui.screens.localHlsTailSeekMs
import app.swarm.tv.app.ui.screens.shouldRestartHlsPlaybackForSeek
import app.swarm.tv.app.ui.screens.trustedRuntimeMs
import app.swarm.tv.core.catalog.MergedEntry
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

data class StreamState(
    val entry: MergedEntry,
    val session: Session? = null,
    /** Waiting for a server to get the title ready. */
    val preparing: Boolean = true,
    /** Given up. Trying again is up to the viewer. */
    val error: String? = null,
    /** Something is wrong but the player is still trying. */
    val trouble: String? = null,
    val playing: Boolean = true,
    val buffering: Boolean = false,
    /** Where in the title it is, whatever part of it the stream covers. */
    val positionMs: Long = 0,
    /** Null while the length isn't known. */
    val durationMs: Long? = null,
    val audioTracks: List<TrackChoice> = emptyList(),
    val subtitleTracks: List<TrackChoice> = emptyList(),
)

/** How long the player may go on trying to reach a server before the viewer is asked. */
private const val GIVE_UP_MS = 45_000L

/** A session that keeps expiring without anything being played is a fault, not a long pause. */
private const val MAX_RECOVERIES = 3
private const val PLAYED_AGAIN_MS = 5_000L

class StreamPlayer(
    private val engine: PlayerEngine,
    private val negotiator: Negotiator,
    private val notices: Notices,
    private val scope: CoroutineScope,
    private val describe: (Session) -> PlayerItem,
    private val listener: Listener,
) {
    interface Listener {
        fun onOpened(session: Session) = Unit
        fun onProgress(state: StreamState) = Unit
        fun onPaused(state: StreamState) = Unit
        fun onEnded(state: StreamState)
        fun onAdvanced() = Unit
        fun onSkipRequested(forward: Boolean) = Unit
    }

    private val current = MutableStateFlow<StreamState?>(null)
    val state: StateFlow<StreamState?> = current.asStateFlow()

    private var opening: Job? = null

    /** The last session being handed back. A new one waits for it, so a server never sees both. */
    private var releasing: Job? = null
    private var givingUp: Job? = null
    private var recoveries = 0
    private var recoveredAtMs = 0L

    /** Position when trouble started; moving past it means it is over. */
    private var troubleAtMs = 0L

    init {
        scope.launch { engine.status.collect(::onStatus) }
        scope.launch { engine.events.collect(::onEvent) }
    }

    fun open(entry: MergedEntry, startMs: Long, play: Boolean = true) {
        recoveries = 0
        reopen(entry, startMs, play)
    }

    private fun reopen(entry: MergedEntry, startMs: Long, play: Boolean) {
        opening?.cancel()
        settle()
        current.value?.session?.let { releasing = negotiator.release(it) }
        engine.stop(comingBack = true)
        current.value = StreamState(
            entry,
            playing = play,
            positionMs = startMs,
            durationMs = entry.entry.durationSecs?.takeIf { it > 0 }?.let { (it * 1_000).toLong() },
        )
        opening = scope.launch {
            releasing?.join()
            val session = try {
                negotiator.open(entry, startMs)
            } catch (error: PlaybackUnavailable) {
                fail(error.message.orEmpty())
                negotiator.reportFailure(entry, null, error.message.orEmpty())
                return@launch
            }
            // It may have been paused while the server was getting ready.
            val stillPlaying = current.value?.playing ?: play
            use(session)
            engine.load(describe(session), session.startMs, stillPlaying)
        }
    }

    private fun use(session: Session) {
        val before = current.value
        current.value = StreamState(
            session.entry,
            session,
            preparing = false,
            playing = before?.playing ?: true,
            buffering = true,
            positionMs = session.offsetMs + session.startMs,
            durationMs = runtimeOf(session, TIME_UNSET_MS),
        )
        listener.onOpened(session)
    }

    /** The engine moved on to [session], which was queued earlier. */
    fun continueWith(session: Session) {
        val finished = current.value?.session
        settle()
        recoveries = 0
        use(session)
        finished?.let { releasing = negotiator.release(it) }
    }

    fun retry() {
        current.value?.let { open(it.entry, it.positionMs) }
    }

    fun togglePlay() {
        val now = current.value ?: return
        if (now.playing) pause() else play()
    }

    fun play() {
        val now = current.value ?: return
        current.value = now.copy(playing = true)
        if (now.session != null) engine.play()
    }

    fun pause() {
        val now = current.value ?: return
        current.value = now.copy(playing = false)
        if (now.session == null) return
        engine.pause()
        listener.onPaused(now)
    }

    /** Within the stream when it covers [targetMs], otherwise by asking the server to start there. */
    fun seekTo(targetMs: Long) {
        val now = current.value ?: return
        val session = now.session ?: return
        val target = targetMs.coerceIn(0, now.durationMs ?: Long.MAX_VALUE)
        if (!session.hls) return moveTo(target, target)
        val withinStream = target - session.offsetMs
        val available = engine.status.value.durationMs
        when {
            !shouldRestartHlsPlaybackForSeek(withinStream, available) -> moveTo(withinStream, target)
            else -> {
                val tail = localHlsTailSeekMs(withinStream, available, session.offsetMs, now.durationMs)
                if (tail != null) moveTo(tail, session.offsetMs + tail) else reopen(now.entry, target, now.playing)
            }
        }
    }

    private fun moveTo(streamMs: Long, titleMs: Long) {
        engine.seekTo(streamMs)
        current.value = current.value?.copy(positionMs = titleMs)
    }

    /**
     * Starts over at the same place, for limits that no longer fit the network.
     * That includes a request still waiting for its answer, which was made with the old limits.
     */
    fun renegotiate() {
        val now = current.value ?: return
        if (now.error == null) reopen(now.entry, now.positionMs, now.playing)
    }

    fun close() {
        opening?.cancel()
        settle()
        val session = current.value?.session
        engine.stop()
        current.value = null
        session?.let { releasing = negotiator.release(it) }
    }

    private fun fail(message: String) {
        settle()
        val now = current.value ?: return
        if (now.session != null) listener.onPaused(now)
        engine.stop()
        now.session?.let { releasing = negotiator.release(it) }
        current.value = now.copy(session = null, preparing = false, buffering = false, playing = false, error = message, trouble = null)
    }

    private fun settle() {
        givingUp?.cancel()
        givingUp = null
    }

    private fun onStatus(status: PlayerStatus) {
        val now = current.value ?: return
        val session = now.session?.takeIf { it.id == status.sessionId } ?: return
        val position = session.offsetMs + status.positionMs
        val movedOn = !status.buffering && position > troubleAtMs
        if (movedOn && now.trouble != null) settle()
        if (recoveries > 0 && position > recoveredAtMs + PLAYED_AGAIN_MS) recoveries = 0
        val next = now.copy(
            playing = status.playing,
            buffering = status.buffering,
            positionMs = position,
            durationMs = runtimeOf(session, status.durationMs),
            trouble = now.trouble.takeUnless { movedOn },
            audioTracks = status.audioTracks,
            subtitleTracks = status.subtitleTracks,
        )
        current.value = next
        if (now.playing && !next.playing) listener.onPaused(next)
        listener.onProgress(next)
    }

    private fun runtimeOf(session: Session, streamMs: Long): Long? = trustedRuntimeMs(
        catalogDurationMs = session.entry.entry.durationSecs?.let { (it * 1_000).toLong() },
        nativeDurationMs = streamMs,
        nativeIsGrowingHlsWindow = session.hls,
    )

    private fun onEvent(event: PlayerEvent) {
        if (event is PlayerEvent.Advanced) return listener.onAdvanced()
        val now = current.value ?: return
        // Not tied to a session: it may be pressed again while the last press is still being answered.
        if (event is PlayerEvent.SkipRequested) return listener.onSkipRequested(event.forward)
        val session = now.session?.takeIf { it.id == event.sessionId } ?: return
        when (event) {
            is PlayerEvent.Advanced, is PlayerEvent.SkipRequested -> Unit
            is PlayerEvent.Ended -> listener.onEnded(now)
            is PlayerEvent.SessionExpired -> {
                if (++recoveries > MAX_RECOVERIES) return fail("Playback stopped. ${session.server.name} keeps ending the stream.")
                recoveredAtMs = now.positionMs
                reopen(now.entry, now.positionMs, now.playing)
            }
            is PlayerEvent.ServerLost -> if (event.gaveUp) {
                fail(negotiator.whyLost(session.server))
                negotiator.reportFailure(now.entry, session.server, "server has gone offline", event.detail)
            } else {
                if (now.trouble != null) return
                troubleAtMs = now.positionMs
                val message = "Lost the connection to \"${session.server.name}\". Trying again…"
                current.value = now.copy(trouble = message)
                negotiator.reportFailure(now.entry, session.server, "server has gone offline", event.detail)
                givingUp = scope.launch {
                    delay(GIVE_UP_MS)
                    fail(negotiator.whyLost(session.server))
                }
            }
            is PlayerEvent.Failed -> {
                val message = "This couldn't be played."
                fail(message)
                notices.show(message, NoticeKind.ERROR)
                negotiator.reportFailure(now.entry, session.server, "Playback failed", event.detail)
            }
        }
    }
}
