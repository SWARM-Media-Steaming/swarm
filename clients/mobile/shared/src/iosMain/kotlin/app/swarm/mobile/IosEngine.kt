package app.swarm.mobile

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.UIKitView
import app.swarm.mobile.platform.*
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import platform.UIKit.UIView

/** The native player receives only a playback item, never a server credential. */
class IosMedia internal constructor(item: PlayerItem) {
    val id = item.sessionId
    val url = item.url
    val title = item.title
    val artist = item.subtitle
    val artwork = item.artworkUrl
    val bitrate = item.maxBitrate
    val audio = item.audioLanguage
    val subtitle = item.subtitleLanguage
    val subtitles = item.subtitles.map { IosTrack(it.id, it.label, it.language, false, it.path) }
}

class IosTrack(
    val id: String,
    val label: String,
    val language: String?,
    val selected: Boolean,
    val url: String?,
)

interface IosPlayer {
    fun attach(events: IosEvents)
    fun load(media: IosMedia, position: Long, play: Boolean)
    fun queue(media: IosMedia?)
    fun play()
    fun pause()
    fun seek(position: Long)
    fun repeatOne(enabled: Boolean)
    fun audio(id: String)
    fun subtitles(id: String?)
    fun stop(comingBack: Boolean)
    fun picture(): UIView
    fun fullscreen(enabled: Boolean, landscape: Boolean)
}

class IosEvents internal constructor(internal val engine: IosEngine) {
    fun progress(id: String, position: Long, duration: Long, playing: Boolean, buffering: Boolean) {
        val old = engine.status.value
        if (old.sessionId != id || engine.held) return
        engine.waiting(buffering)
        engine.status.value = old.copy(
            positionMs = position, durationMs = duration, playing = playing, buffering = buffering,
        )
    }

    fun tracks(id: String, audio: List<IosTrack>, subtitles: List<IosTrack>) {
        val old = engine.status.value
        if (old.sessionId != id) return
        fun choice(track: IosTrack) = TrackChoice(track.id, track.label, track.selected, track.language)
        engine.status.value = old.copy(audioTracks = audio.map(::choice), subtitleTracks = subtitles.map(::choice))
    }

    fun ended(id: String) = engine.emit(PlayerEvent.Ended(id))
    fun advanced(id: String) = engine.advanced(id)
    fun expired(id: String) = engine.emit(PlayerEvent.SessionExpired(id))
    fun failed(id: String) = engine.failed(id)
    fun skip(id: String, forward: Boolean) = engine.emit(PlayerEvent.SkipRequested(id, forward))
    fun paused() = engine.pause()
    fun resume() = engine.play()
}

/** A stream that kept the player waiting this long didn't fail, its server went quiet. */
private val SERVER_LOST_AFTER = 30.seconds

internal class IosEngine(
    private val player: IosPlayer,
    private val clock: TimeSource = TimeSource.Monotonic,
) : VideoEngine {
    override val status = MutableStateFlow(PlayerStatus())
    override val events = MutableSharedFlow<PlayerEvent>(extraBufferCapacity = 16)
    private var current: PlayerItem? = null
    private var next: PlayerItem? = null
    private var intended = false
    private var waitingSince: TimeMark? = null
    var held = false
        private set

    init {
        player.attach(IosEvents(this))
    }

    fun emit(event: PlayerEvent) {
        if (!held && current?.sessionId == event.sessionId) events.tryEmit(event)
    }

    fun waiting(now: Boolean) {
        waitingSince = if (now) waitingSince ?: clock.markNow() else null
    }

    fun failed(id: String) {
        val waited = waitingSince?.elapsedNow()
        emit(
            if (waited != null && waited >= SERVER_LOST_AFTER) {
                PlayerEvent.ServerLost(id, "The server stopped sending the stream.", gaveUp = true)
            } else {
                PlayerEvent.Failed(id, "The player couldn't open this stream.")
            },
        )
    }

    fun advanced(id: String) {
        val queued = next?.takeIf { it.sessionId == id } ?: return
        current = queued
        next = null
        waitingSince = null
        status.value = PlayerStatus(id, playing = intended)
        events.tryEmit(PlayerEvent.Advanced(id))
    }

    override fun load(item: PlayerItem, startMs: Long, play: Boolean) {
        current = item
        next = null
        intended = play
        waitingSince = null
        status.value = PlayerStatus(item.sessionId, startMs, playing = play)
        if (!held) player.load(IosMedia(item), startMs, play)
    }

    override fun queueNext(item: PlayerItem?) {
        next = item
        if (!held) player.queue(item?.let(::IosMedia))
    }

    override fun play() {
        if (current == null) return
        intended = true
        if (!held) player.play()
    }

    override fun pause() {
        intended = false
        if (!held) player.pause()
        status.value = status.value.copy(playing = false, buffering = false)
    }

    override fun seekTo(positionMs: Long) {
        status.value = status.value.copy(positionMs = positionMs)
        if (!held) player.seek(positionMs)
    }

    override fun repeatCurrent(repeat: Boolean) = player.repeatOne(repeat)

    override fun selectAudio(id: String) {
        val language = status.value.audioTracks.find { it.id == id }?.language
        current = current?.copy(audioLanguage = language)
        if (!held) player.audio(id)
    }

    override fun selectSubtitles(id: String?) {
        val language = status.value.subtitleTracks.find { it.id == id }?.language
        current = current?.copy(subtitleLanguage = language)
        if (!held) player.subtitles(id)
    }

    override fun stop(comingBack: Boolean) {
        current = null
        next = null
        intended = false
        status.value = PlayerStatus()
        player.stop(comingBack)
    }

    /** Preserve the user's intent even when a second change interrupts the first check. */
    fun hold() {
        if (held) return
        held = true
        waitingSince = null
        // Pausing alone would still let AVPlayer fetch ahead. The player also has
        // to know it was playing, in case a call begins before this is over.
        if (current != null) player.stop(comingBack = true)
    }

    fun restore(renew: (String) -> String) {
        held = false
        fun PlayerItem.fresh() = copy(
            url = renew(url),
            artworkUrl = artworkUrl?.let(renew),
            subtitles = subtitles.map { it.copy(path = renew(it.path)) },
        )
        current = current?.fresh()
        next = next?.fresh()
        val item = current ?: return
        if (item.url.isEmpty()) {
            emit(PlayerEvent.Failed(item.sessionId, "The stream is no longer available."))
            return
        }
        // Recreate even a paused item, because AVPlayer can buffer ahead of play.
        player.load(IosMedia(item), status.value.positionMs, intended)
        player.queue(next?.let(::IosMedia))
    }

    @OptIn(ExperimentalForeignApi::class)
    @Composable
    override fun Picture(modifier: Modifier, fullScreen: Boolean, turnToLandscape: Boolean) {
        UIKitView(factory = { player.picture() }, modifier = modifier)
        DisposableEffect(fullScreen, turnToLandscape) {
            player.fullscreen(fullScreen, turnToLandscape)
            onDispose { player.fullscreen(false, false) }
        }
    }
}
