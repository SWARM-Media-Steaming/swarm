/** Movies and episodes: resume, saved progress, skip buttons and what plays next. */
package app.swarm.mobile.playback

import app.swarm.mobile.Notices
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.library.ArtKind
import app.swarm.mobile.library.Library
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.platform.VideoEngine
import app.swarm.tv.app.data.episodeNumberLabel
import app.swarm.tv.app.ui.screens.CONTINUE_COUNTDOWN_SECS
import app.swarm.tv.app.ui.screens.PERIODIC_POSITION_SAVE_MS
import app.swarm.tv.app.ui.screens.SKIP_INTRO_OFFER_MS
import app.swarm.tv.app.ui.screens.creditsUpNextSegment
import app.swarm.tv.app.ui.screens.nextIntroOffer
import app.swarm.tv.app.ui.screens.nextPostCreditsOffer
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.SkipSegment
import app.swarm.tv.core.peer.SkipSegmentKind
import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/** What the video screen offers on top of the picture. */
data class VideoOffers(
    /** The episode after this one, if there is one. */
    val next: MergedEntry? = null,
    /** A part that can be jumped over right now. */
    val skip: SkipSegment? = null,
    /** Seconds until [next] starts by itself, or null when it isn't about to. */
    val upNextInSecs: Int? = null,
)

class VideoPlayer(
    val engine: VideoEngine,
    private val saved: SavedState,
    private val library: Library,
    negotiator: Negotiator,
    notices: Notices,
    private val scope: CoroutineScope,
    private val onStarting: () -> Unit,
) : StreamPlayer.Listener {
    private val player = StreamPlayer(engine, negotiator, notices, scope, ::describe, this)
    val state: StateFlow<StreamState?> = player.state

    private val current = MutableStateFlow(VideoOffers())
    val offers: StateFlow<VideoOffers> = current.asStateFlow()

    private var savedAtMs = 0L
    private var dismissedSkip: SkipSegment? = null
    private var skipOfferedAtMs = 0L
    private var upNextDismissed = false
    private var countdown: Job? = null
    private var ended = false

    /** Kept from one episode to the next, until the viewer opens something else. */
    private var subtitleLanguage: String? = null

    fun play(entry: MergedEntry, fromStart: Boolean = false) {
        val resumeSecs = library.watchState(entry)?.takeUnless { it.watched }?.positionSecs ?: 0.0
        onStarting()
        subtitleLanguage = null
        start(entry, if (fromStart) 0 else (resumeSecs * 1_000).toLong())
    }

    private fun start(entry: MergedEntry, startMs: Long) {
        countdown?.cancel()
        countdown = null
        dismissedSkip = null
        upNextDismissed = false
        savedAtMs = startMs
        ended = false
        val next = entry.takeIf { it.entry.kind == MediaKind.EPISODE }
            ?.let { CatalogGrouping.nextEpisode(it, library.view.value.shows) }
        current.value = VideoOffers(next = next)
        player.open(entry, startMs)
    }

    fun togglePlay() = player.togglePlay()
    fun retry() = player.retry()

    fun selectAudio(id: String) {
        engine.selectAudio(id)
        val now = state.value ?: return
        val language = now.audioTracks.firstOrNull { it.id == id }?.language ?: return
        showNameOf(now.entry)?.let { saved.audioLanguages.value += it to language }
    }

    /** Null turns them off. */
    fun selectSubtitles(id: String?) {
        engine.selectSubtitles(id)
        subtitleLanguage = state.value?.subtitleTracks?.firstOrNull { it.id == id }?.language
    }

    private fun showNameOf(entry: MergedEntry): String? = library.view.value.showOf(entry)?.show

    fun seekTo(positionMs: Long) {
        cancelUpNext()
        ended = false
        player.seekTo(positionMs)
    }

    fun seekBy(deltaMs: Long) {
        state.value?.let { seekTo(it.positionMs + deltaMs) }
    }

    /** Jumps to the end of the part being offered. */
    fun skip() {
        val segment = current.value.skip ?: return
        dismissSkip(segment)
        segment.endMs?.let(player::seekTo)
    }

    fun playNext() {
        val next = current.value.next ?: return
        save()
        start(next, startMs = resumePointOf(next))
    }

    private fun resumePointOf(entry: MergedEntry): Long =
        library.watchState(entry)?.takeUnless { it.watched }?.let { (it.positionSecs * 1_000).toLong() } ?: 0

    /** Watch the credits: the next episode doesn't start by itself. */
    fun cancelUpNext() {
        if (countdown == null) return
        countdown?.cancel()
        countdown = null
        upNextDismissed = true
        current.value = current.value.copy(upNextInSecs = null)
    }

    /** Ends playback, keeping the position. Also what happens when the app leaves the screen. */
    fun close() {
        if (state.value == null) return
        save()
        countdown?.cancel()
        countdown = null
        player.close()
        current.value = VideoOffers()
    }

    /** This device moved to mobile data, so a stream chosen on Wi-Fi may be too big. */
    fun fitToNetwork() = player.renegotiate()

    override fun onProgress(state: StreamState) {
        if (abs(state.positionMs - savedAtMs) >= PERIODIC_POSITION_SAVE_MS && !state.buffering) save()
        offerSkip(state)
        val credits = state.durationMs?.let { creditsUpNextSegment(state.entry.entry.skipSegments, state.positionMs, it) }
        if (credits != null) startCountdown()
    }

    override fun onPaused(state: StreamState) = save()

    override fun onEnded(state: StreamState) {
        val durationMs = state.durationMs ?: state.positionMs
        library.savePosition(state.entry, durationMs / 1_000.0, durationMs / 1_000.0)
        savedAtMs = durationMs
        ended = true
        if (current.value.next == null || upNextDismissed) close() else startCountdown()
    }

    private fun startCountdown() {
        if (countdown != null || upNextDismissed || current.value.next == null) return
        countdown = scope.launch {
            var left = CONTINUE_COUNTDOWN_SECS
            while (left > 0) {
                current.value = current.value.copy(upNextInSecs = left)
                delay(1_000)
                // Pausing during the credits means "wait".
                if (ended || state.value?.playing == true) left--
            }
            countdown = null
            playNext()
        }
    }

    private fun offerSkip(state: StreamState) {
        val segments = state.entry.entry.skipSegments
        if (segments.isEmpty()) return
        val offered = current.value.skip
        val isEpisode = state.entry.entry.kind == MediaKind.EPISODE
        val offer = nextIntroOffer(segments, state.positionMs, isEpisode, offered, dismissedSkip)
            ?: nextPostCreditsOffer(segments, state.positionMs, state.durationMs ?: 0, !isEpisode, offered, dismissedSkip)
        if (offer != offered) {
            skipOfferedAtMs = state.positionMs
            current.value = current.value.copy(skip = offer)
        } else if (offer != null && state.positionMs - skipOfferedAtMs >= SKIP_INTRO_OFFER_MS) {
            dismissSkip(offer)
        }
    }

    private fun dismissSkip(segment: SkipSegment) {
        dismissedSkip = segment
        current.value = current.value.copy(skip = null)
    }

    private fun save() {
        val now = state.value ?: return
        if (now.session == null || now.positionMs <= 0) return
        // A finished video of unknown length is already saved as watched. Saving again would undo that.
        if (now.durationMs == null && ended) return
        savedAtMs = now.positionMs
        // A length of zero means unknown: the place is kept, and nothing counts as watched by fraction.
        library.savePosition(now.entry, now.positionMs / 1_000.0, (now.durationMs ?: 0) / 1_000.0)
    }

    private fun describe(session: Session) = PlayerItem(
        sessionId = session.id,
        url = session.source.url,
        hls = session.hls,
        maxBitrate = session.source.maxBitrate,
        title = session.entry.entry.displayTitle(),
        subtitle = episodeNumberLabel(session.entry),
        artworkUrl = library.artwork(session.entry, ArtKind.STILL)?.url,
        subtitles = session.source.subtitles,
        audioLanguage = showNameOf(session.entry)?.let(saved.audioLanguages.value::get),
        subtitleLanguage = subtitleLanguage,
    )
}

fun skipLabel(segment: SkipSegment): String = when (segment.kind) {
    SkipSegmentKind.INTRO -> "Skip intro"
    SkipSegmentKind.CREDITS -> "Skip credits"
    SkipSegmentKind.RECAP -> "Skip recap"
    SkipSegmentKind.PREVIEW -> "Skip preview"
}
