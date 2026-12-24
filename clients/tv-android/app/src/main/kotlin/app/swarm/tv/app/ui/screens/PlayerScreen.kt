/**
 * Plays [url] — a negotiated budgeted-direct or HLS URL from
 * [app.swarm.tv.core.catalog.CatalogSession.preparePlayback] — through a
 * standard Media3 `ExoPlayer`/`PlayerView`. ExoPlayer's own HTTP data
 * source needs nothing more exotic than what
 * [app.swarm.tv.core.proxy.PeerLoopbackProxy] already speaks (proven with a
 * plain OkHttp client in `PeerQuicClientInteropTest`), so this screen is
 * mechanical: point it at the local proxy URL like any other HTTP stream.
 *
 * Resume/watched state: seeks to [resumePositionSecs] on prepare, reports
 * position back via [onPositionUpdate] periodically while playing, and
 * again on final disposal (back pressed, or navigated away from) — this
 * screen itself knows nothing about persistence, `SwarmViewModel` owns
 * deciding what to do with that report. The periodic save exists because
 * disposal never fires if the process dies outright — e.g. a TV switched
 * off mid-stream (#77) — so without it the resume point would silently
 * stay wherever it was at the last normal exit instead of near the true
 * last-watched position.
 *
 * Continue/autoplay: when [hasNext] is true, the same "Up next" overlay can
 * appear two ways (#80, #536). If the episode's credits marker — including
 * an open-ended one that runs to the end of the file — starts inside the
 * last ten minutes and past halfway, the overlay pops as soon as playback
 * enters it. A marker that starts after the file or far earlier is ignored.
 * The window is measured against the real runtime (the catalog's, or a
 * direct-play file's own), never a growing HLS window; with no runtime the
 * prompt waits for the end.
 * Cancel/Back there just dismisses the overlay so credits keep playing
 * underneath. Otherwise (no trusted credits marker, or the viewer already
 * dismissed that early offer) it falls back to appearing when playback
 * reaches `Player.STATE_ENDED` naturally, where Cancel/Back instead exits
 * through [onBack] since there is nothing left to keep watching. Either
 * way, "Play now" behaves the same. Manual-exit resume/position-save is
 * untouched by any of this — [onDispose] always fires the same report
 * regardless of which path led to disposal.
 */
package app.swarm.tv.app.ui.screens

import android.content.Context
import android.content.res.ColorStateList
import android.media.audiofx.LoudnessEnhancer
import android.net.Uri
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.widget.ImageButton
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.focusable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.foundation.border
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.ForwardingPlayer
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.TrackGroup
import androidx.media3.common.Tracks
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.common.util.Util
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.LoadEventInfo
import androidx.media3.exoplayer.source.MediaLoadData
import androidx.media3.exoplayer.trackselection.AdaptiveTrackSelection
import androidx.media3.exoplayer.trackselection.DefaultTrackSelector
import androidx.media3.exoplayer.upstream.DefaultBandwidthMeter
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy.LoadErrorInfo
import androidx.media3.ui.PlayerView
import androidx.tv.material3.Button
import androidx.tv.material3.Card
import androidx.tv.material3.Border
import androidx.tv.material3.CardDefaults
import androidx.tv.material3.Glow
import androidx.tv.material3.LocalContentColor
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.tv.material3.ButtonDefaults
import app.swarm.tv.app.OnHdmiOutputRemoved
import app.swarm.tv.app.PausePlayerWhenAppBackgrounded
import app.swarm.tv.app.buildWithAudioFocus
import app.swarm.tv.app.reopenIfExpired
import app.swarm.tv.app.data.AndroidAudioLanguagePreferenceStore
import app.swarm.tv.app.data.AndroidAudioBoostStore
import app.swarm.tv.app.data.episodeNumberLabel
import app.swarm.tv.app.data.pauseRecommendationTitle
import app.swarm.tv.app.data.PreparedEpisodePlayback
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.components.SelectableChip
import app.swarm.tv.app.ui.components.ProblemReportPicker
import app.swarm.tv.app.ui.components.swarmActionButtonColors
import app.swarm.tv.app.ui.components.swarmQuietButtonBorder
import app.swarm.tv.app.ui.components.swarmQuietButtonColors
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmBorder
import app.swarm.tv.app.ui.theme.SwarmAccentHot
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmSurface
import app.swarm.tv.app.ui.theme.SwarmText
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.SkipSegment
import app.swarm.tv.core.peer.SkipSegmentKind
import app.swarm.tv.core.peer.SubtitleTrack
import java.io.EOFException
import java.io.IOException
import java.net.ProtocolException
import java.net.SocketException
import java.net.SocketTimeoutException
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest

private const val CONTINUE_COUNTDOWN_SECS = 8
private const val SERVER_OFFLINE_RETRY_DELAY_MS = 2_000L
private const val SKIP_INTRO_OFFER_MS = 10_000L
private const val INTRO_POSITION_POLL_MS = 250L
private const val PERIODIC_POSITION_SAVE_MS = 15_000L
internal const val BUFFERING_QUALITY_RECOVERY_MS = 30_000L
internal const val STARTUP_BUFFERING_QUALITY_RECOVERY_MS = 4_000L
private const val BUFFERING_VIDEO_BITRATE_PERCENT = 80L

// A video wait shorter than this recovers before the viewer registers it, so
// the buffering toast stays hidden unless playback is still stalled after the
// delay. Cancelled the moment the player leaves its loading state.
internal const val BUFFERING_NOTIFICATION_DELAY_MS = 3_000L

/** Rewind/fast-forward step for D-pad left/right, the remote's dedicated
 * transport keys, and the native controller's buttons — 15 seconds, like
 * mainstream streaming apps (#498). Android's own key-repeat mechanism
 * redelivers ACTION_DOWN with an incrementing repeatCount while a hardware
 * button stays held, so applying those repeats (paced by
 * [SCRUB_REPEAT_INTERVAL_MS]) is what makes holding the button keep
 * scrubbing in 15-second increments. */
internal const val PLAYBACK_SEEK_STEP_MS = 15_000L

/** How long a burst of skip presses must go quiet before it commits a real
 * Player.seekTo (see [coalescedSeekTargetMs]). Short enough that a single,
 * isolated press still feels instant. */
internal const val SEEK_COALESCE_QUIET_MS = 250L

/** Returns the [kind] IntroDB marker covering [positionMs], using IntroDB's
 * null-start convention for a segment that begins with the episode.
 * Open-ended segments (no [SkipSegment.endMs]) cannot provide a skip target
 * or a reliable "still in this section" bound, so they're ignored — same
 * reasoning [activeIntroSegment] always applied, generalized to any kind. */
internal fun activeSkipSegment(segments: List<SkipSegment>, positionMs: Long, kind: SkipSegmentKind): SkipSegment? =
    segments.firstOrNull { segment ->
        if (segment.kind != kind) return@firstOrNull false
        val start = segment.startMs ?: 0L
        val end = segment.endMs ?: return@firstOrNull false
        start >= 0L && end > start && positionMs >= start && positionMs < end
    }

internal fun activeIntroSegment(segments: List<SkipSegment>, positionMs: Long): SkipSegment? =
    activeSkipSegment(segments, positionMs, SkipSegmentKind.INTRO)

/** How close to the end a credits start must fall before it may pop Up next.
 * Keep in sync with `swarm_media::credits::CREDITS_TAIL_WINDOW_MS`. */
internal const val CREDITS_UP_NEXT_TAIL_MS = 10 * 60 * 1000L

/** Earliest media time at which a credits start is trusted. `null` when the
 * duration is unknown — Up next then waits for the real end of the file. */
internal fun creditsWindowStartMs(durationMs: Long): Long? {
    if (durationMs <= 0L) return null
    val half = durationMs / 2
    val tail = (durationMs - CREDITS_UP_NEXT_TAIL_MS).coerceAtLeast(0L)
    return maxOf(half, tail)
}

/**
 * CREDITS marker that should pop Up next and show the "Credits" label.
 * Open-ended markers (`endMs == null`) run to [durationMs]. Skip intro and
 * the movie "Skip credits" offer stay on [activeSkipSegment], which still
 * requires a real end to jump to.
 */
internal fun creditsUpNextSegment(
    segments: List<SkipSegment>,
    positionMs: Long,
    durationMs: Long,
): SkipSegment? {
    val earliest = creditsWindowStartMs(durationMs) ?: return null
    return segments.firstOrNull { segment ->
        if (segment.kind != SkipSegmentKind.CREDITS) return@firstOrNull false
        val start = segment.startMs ?: return@firstOrNull false
        if (start < 0L || start >= durationMs || start < earliest) return@firstOrNull false
        val end = segment.endMs ?: durationMs
        end > start && positionMs >= start && positionMs < end
    }
}

/**
 * The media's runtime for sanity checks such as the credits Up next window,
 * or null when it is unknown. The catalog's probed duration wins. Without it,
 * direct play can use the file's own duration, but an HLS EVENT session
 * cannot: its native duration is only the window generated so far, which
 * would let a bogus early credits marker pass the end-of-episode guard.
 */
internal fun trustedRuntimeMs(
    catalogDurationMs: Long?,
    nativeDurationMs: Long,
    nativeIsGrowingHlsWindow: Boolean,
): Long? {
    if (catalogDurationMs != null && catalogDurationMs > 0L) return catalogDurationMs
    if (nativeIsGrowingHlsWindow) return null
    return nativeDurationMs.takeIf { it != C.TIME_UNSET && it > 0L }
}

/**
 * Next value for the on-surface "Skip intro" offer, given the live playhead.
 *
 * Deliberately keyed only on the INTRO marker under [positionMs] — NOT on
 * transient buffering or overlay state (#102). When the next episode is
 * started from the pause screen there is no preloaded, pre-buffered player,
 * so its opening seconds are spent rebuffering over the peer proxy; folding
 * `isLoading` into this decision let each of those stalls null out a valid
 * offer, and for a short intro that begins at 0:00 (Aqua Teen Hunger Force
 * being the repro) the offer could churn away before it was ever pressable.
 * The pause/continue overlays still hide the button at the call site.
 *
 * Returns [current] unchanged while the active marker is the one the viewer
 * already dismissed, so a click or timeout stays dismissed until the
 * playhead reaches a different marker.
 */
internal fun nextIntroOffer(
    segments: List<SkipSegment>,
    positionMs: Long,
    isEpisode: Boolean,
    current: SkipSegment?,
    dismissed: SkipSegment?,
): SkipSegment? {
    if (!isEpisode) return null
    val active = activeSkipSegment(segments, positionMs, SkipSegmentKind.INTRO) ?: return null
    return if (active == dismissed) current else active
}

/** Slack below the media duration: a CREDITS marker whose end is within this
 * of the true end has nothing after it worth skipping to. */
internal const val POST_CREDITS_MIN_REMAINING_MS = 5_000L

/**
 * Next value for the movie-only "Skip credits" offer: while the playhead is in
 * a CREDITS marker with a known end, offer a jump to that end, where a
 * post-credits scene would begin. Returns null for episodes (they use the
 * next-episode prompt instead) and when the marker ends at/after the end of
 * the media ([durationMs] known), since there is no post-credits scene to
 * reach. Returns [current] while the active marker is the dismissed one.
 */
internal fun nextPostCreditsOffer(
    segments: List<SkipSegment>,
    positionMs: Long,
    durationMs: Long,
    isMovie: Boolean,
    current: SkipSegment?,
    dismissed: SkipSegment?,
): SkipSegment? {
    if (!isMovie) return null
    val active = activeSkipSegment(segments, positionMs, SkipSegmentKind.CREDITS) ?: return null
    val end = active.endMs ?: return null
    if (durationMs > 0L && end > durationMs - POST_CREDITS_MIN_REMAINING_MS) return null
    return if (active == dismissed) current else active
}

private const val AUDIO_BOOST_MAX_MILLIBELS = 10_000

// Bounds are checked before multiplying: a huge level would otherwise overflow Int and wrap to 0 mB.
internal fun audioBoostGainMillibels(levelDb: Int): Int = when {
    levelDb <= 0 -> 0
    levelDb >= AUDIO_BOOST_MAX_MILLIBELS / 1000 -> AUDIO_BOOST_MAX_MILLIBELS
    else -> levelDb * 1000
}

internal fun audioBoostStatusFor(levelDb: Int, sessionId: Int, passthrough: Boolean = false): String = when {
    levelDb <= 0 -> "Off"
    sessionId == C.AUDIO_SESSION_ID_UNSET || sessionId <= 0 -> "Unavailable: audio session not ready"
    passthrough -> "Unavailable: passthrough audio cannot be boosted"
    else -> "Active on decoded audio"
}

internal const val AUDIO_BOOST_UNAVAILABLE_STATUS = "Unavailable on this audio output"

internal enum class RemotePlaybackAction {
    TOGGLE_PLAY_PAUSE,
    PLAY,
    PAUSE,
    SEEK_FORWARD,
    SEEK_BACK,
    SHOW_CONTROLS,
}

internal enum class PlaybackBackAction {
    EXIT,
    HIDE_CONTROLS,
    DISMISS_SCRUB,
    PAUSE,
    DISMISS_CONTINUE_PROMPT,
}

/** Fire TV remotes send these as activity key events, rather than invoking
 * Media3 commands out of band. Keep the mapping independent of focus so the
 * transport buttons still work while a Compose pause/continue overlay owns
 * focus instead of the embedded [PlayerView]. */
internal fun remotePlaybackAction(keyCode: Int): RemotePlaybackAction? = when (keyCode) {
    KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE,
    KeyEvent.KEYCODE_HEADSETHOOK,
    -> RemotePlaybackAction.TOGGLE_PLAY_PAUSE
    KeyEvent.KEYCODE_MEDIA_PLAY -> RemotePlaybackAction.PLAY
    KeyEvent.KEYCODE_MEDIA_PAUSE -> RemotePlaybackAction.PAUSE
    KeyEvent.KEYCODE_MEDIA_FAST_FORWARD,
    KeyEvent.KEYCODE_MEDIA_SKIP_FORWARD,
    -> RemotePlaybackAction.SEEK_FORWARD
    KeyEvent.KEYCODE_MEDIA_REWIND,
    KeyEvent.KEYCODE_MEDIA_SKIP_BACKWARD,
    -> RemotePlaybackAction.SEEK_BACK
    KeyEvent.KEYCODE_MENU,
    KeyEvent.KEYCODE_SETTINGS,
    KeyEvent.KEYCODE_MEDIA_TOP_MENU,
    -> RemotePlaybackAction.SHOW_CONTROLS
    else -> null
}

/** D-pad shortcuts belong to the bare playing video surface. Once playback
 * is paused, Compose owns the keys for pause-screen navigation; once Media3's
 * controller is visible, it owns them for moving between and activating its
 * controls. */
internal fun videoSurfacePlaybackAction(
    keyCode: Int,
    playWhenReady: Boolean,
    controlsVisible: Boolean,
    // True while an on-surface Compose button (currently the "Skip intro"
    // offer) holds D-pad focus. When a button is focused, Select must click
    // that button and the D-pad must interact with it, never pause or seek
    // the video underneath it (#94).
    surfaceButtonFocused: Boolean = false,
): RemotePlaybackAction? {
    if (!playWhenReady || controlsVisible || surfaceButtonFocused) return null
    return when (keyCode) {
        KeyEvent.KEYCODE_DPAD_LEFT -> RemotePlaybackAction.SEEK_BACK
        KeyEvent.KEYCODE_DPAD_RIGHT -> RemotePlaybackAction.SEEK_FORWARD
        KeyEvent.KEYCODE_DPAD_CENTER,
        KeyEvent.KEYCODE_ENTER,
        KeyEvent.KEYCODE_NUMPAD_ENTER,
        -> RemotePlaybackAction.PAUSE
        else -> null
    }
}

internal fun playbackBackAction(
    showPauseOverlay: Boolean,
    showContinuePrompt: Boolean,
    controlsVisible: Boolean,
    // True only while the current continue prompt was triggered by an
    // in-progress CREDITS marker rather than STATE_ENDED (#80) — playback is
    // still going underneath it, so Back should dismiss the offer and keep
    // watching rather than exit.
    continuePromptDismissable: Boolean = false,
    scrubOverlayVisible: Boolean = false,
): PlaybackBackAction = when {
    showContinuePrompt && continuePromptDismissable -> PlaybackBackAction.DISMISS_CONTINUE_PROMPT
    showPauseOverlay || showContinuePrompt -> PlaybackBackAction.EXIT
    scrubOverlayVisible -> PlaybackBackAction.DISMISS_SCRUB
    controlsVisible -> PlaybackBackAction.HIDE_CONTROLS
    else -> PlaybackBackAction.PAUSE
}

/** Media3's `PlayerControlView` parks D-pad focus on one of its own transport
 * buttons and never hands it back when the controller hides — whether the
 * viewer dismissed it or it simply timed out on its own after being shown
 * mid-playback or during an episode autoplay handoff. Those buttons live
 * outside the Compose focus tree, so the surface's `onPreviewKeyEvent` stops
 * seeing Select and the remote looks dead until Back moves focus off the
 * now-invisible controller. Reclaim focus for the bare video surface whenever
 * the controller goes away and no Compose overlay legitimately owns it (#154). */
internal fun shouldReclaimSurfaceFocusOnControllerHidden(
    controllerVisible: Boolean,
    overlayOwnsFocus: Boolean,
): Boolean = !controllerVisible && !overlayOwnsFocus

/** A post-start HLS stall means the selected rendition has outrun the
 * connection. Direct play has no alternate rendition, and pausing must never
 * look like a bandwidth problem. */
internal fun shouldStartBufferingQualityRecovery(
    playbackState: Int,
    hasStartedPlayback: Boolean,
    playWhenReady: Boolean,
    playbackMode: PlaybackMode,
    hasVideo: Boolean,
): Boolean = playbackState == Player.STATE_BUFFERING &&
    hasStartedPlayback &&
    playWhenReady &&
    playbackMode == PlaybackMode.HLS &&
    hasVideo

/** Startup gets a short grace period before applying the same conservative
 * HLS ceiling. Unlike mid-playback recovery there may not be a selected video
 * format yet, so the negotiated ceiling is used as the reference bitrate. */
internal fun shouldStartStartupQualityRecovery(
    playbackState: Int,
    hasStartedPlayback: Boolean,
    playWhenReady: Boolean,
    playbackMode: PlaybackMode,
): Boolean = playbackState == Player.STATE_BUFFERING &&
    !hasStartedPlayback &&
    playWhenReady &&
    playbackMode == PlaybackMode.HLS

/** Caps video at 80% of the currently selected rendition, which forces
 * Media3 onto the next viable HLS rung. If Media3 has not exposed that
 * rendition's bitrate yet, the negotiated ceiling is the conservative
 * fallback. An existing recovery cap can only become tighter. */
internal fun bufferingRecoveryVideoBitrateCap(
    selectedVideoBitrate: Int?,
    negotiatedMaxBitrate: Long,
    currentMaxVideoBitrate: Int,
): Int? {
    val referenceBitrate = selectedVideoBitrate
        ?.takeIf { it > 0 }
        ?.toLong()
        ?: negotiatedMaxBitrate.takeIf { it > 0 }
        ?: return null
    val reducedBitrate = (referenceBitrate * BUFFERING_VIDEO_BITRATE_PERCENT / 100L)
        .coerceIn(1L, Int.MAX_VALUE.toLong())
        .toInt()
    return minOf(reducedBitrate, currentMaxVideoBitrate)
}

internal data class PlaybackPlayerConfig(
    val sessionId: String,
    val url: String,
    val title: String,
    val maxBitrate: Long,
    val subtitles: List<SubtitleTrack>,
    val resumePositionSecs: Double,
)

private fun PreparedEpisodePlayback.toPlayerConfig() = PlaybackPlayerConfig(
    sessionId = sessionId,
    url = url,
    title = title,
    maxBitrate = maxBitrate,
    subtitles = subtitles,
    resumePositionSecs = resumePositionSecs,
)

/** Media3 normally gives up after a small number of failed loads. A server
 * outage is different from a bad asset or decoder failure: keep requesting
 * the current Range/HLS segment so already-buffered media can play out and
 * playback can resume without user intervention when the route returns. */
private class ServerOfflineRetryPolicy : DefaultLoadErrorHandlingPolicy(Int.MAX_VALUE) {
    override fun getRetryDelayMsFor(loadErrorInfo: LoadErrorInfo): Long {
        val responseCode = playbackHttpResponseCode(loadErrorInfo.exception)
        return when {
            isServerOfflineLoadError(loadErrorInfo.exception) -> SERVER_OFFLINE_RETRY_DELAY_MS
            // A permanent HTTP response (especially the expired-session
            // 404 handled by onPlayerError) must not inherit the unlimited
            // transport retry count.
            responseCode != null -> C.TIME_UNSET
            else -> super.getRetryDelayMsFor(loadErrorInfo)
        }
    }
}

internal fun serverOfflineMediaSourceFactory(context: Context): DefaultMediaSourceFactory =
    DefaultMediaSourceFactory(context.applicationContext)
        .setLoadErrorHandlingPolicy(ServerOfflineRetryPolicy())

internal fun isServerOfflineHttpStatus(responseCode: Int): Boolean =
    responseCode == 500 || responseCode == 502 || responseCode == 503 || responseCode == 504

internal fun playbackHttpResponseCode(error: Throwable): Int? =
    generateSequence<Throwable>(error) { it.cause }
        .filterIsInstance<HttpDataSource.InvalidResponseCodeException>()
        .firstOrNull()
        ?.responseCode

/** Intentionally narrow: codec/parser failures and permanent 4xx asset
 * errors must still become terminal player errors instead of retry loops. */
internal fun isServerOfflineLoadError(error: IOException): Boolean =
    generateSequence<Throwable>(error) { it.cause }.any { cause ->
        when (cause) {
            is HttpDataSource.InvalidResponseCodeException -> isServerOfflineHttpStatus(cause.responseCode)
            is SocketException,
            is SocketTimeoutException,
            is EOFException,
            is ProtocolException,
            -> true
            else -> false
        }
    }

/** Accumulates a burst of rapid skip presses (mashed, or held via Android's
 * key-repeat redelivering ACTION_DOWN) into a single pending target, instead
 * of the caller reissuing Player.seekTo once per press. On a direct-play MKV,
 * every seekTo tears down and restarts Media3's progressive extractor read;
 * firing that once per key-repeat tick could land the restart mid-EBML-
 * element, corrupting the parse (ERROR_CODE_PARSING_CONTAINER_MALFORMED) and
 * — from the resulting burst of transport IOExceptions on the abandoned
 * loads — falsely tripping the "server has gone offline" banner (#443). The
 * caller commits [pendingTargetMs] with a real seekTo only once presses stop
 * arriving for [SEEK_COALESCE_QUIET_MS]. */
internal fun coalescedSeekTargetMs(
    pendingTargetMs: Long?,
    currentPositionMs: Long,
    deltaMs: Long,
    // Known media duration; holding fast-forward stops at the end instead of
    // piling up an unreachable target the timeline bar cannot show.
    durationMs: Long? = null,
): Long {
    val target = ((pendingTargetMs ?: currentPositionMs) + deltaMs).coerceAtLeast(0L)
    return if (durationMs != null && durationMs > 0L) target.coerceAtMost(durationMs) else target
}

/** Position drawn on the pause-screen playback bar. While a rewind or
 * fast-forward burst is in flight, show the pending target immediately
 * instead of the playhead the player has not seeked to yet. */
internal fun pauseBarDisplayedPositionMs(
    playerPositionMs: Long,
    scrubPositionMs: Long,
    scrubbing: Boolean,
): Long = (if (scrubbing) scrubPositionMs else playerPositionMs).coerceAtLeast(0L)

/** Whether a pause-bar rewind/fast-forward activation should step.
 * A hardware key uses the playing-surface repeat pace. A click with no key
 * (the button's onClick, including the first D-pad Center) is dropped when
 * a key for that same press was just applied, so one press cannot seek twice. */
internal fun pauseTransportPressShouldSeek(
    event: KeyEvent?,
    nowMs: Long,
    lastAppliedEventTimeMs: Long?,
): Boolean {
    if (event != null) {
        return shouldApplySeekStep(event.repeatCount, event.eventTime, lastAppliedEventTimeMs)
    }
    return lastAppliedEventTimeMs == null || nowMs - lastAppliedEventTimeMs >= SCRUB_REPEAT_INTERVAL_MS
}

/** Delays an offline report until a retryable load failure actually exhausts
 * the player's buffer. A single timed-out prefetch can recover without the
 * viewer noticing (and without the server ever going offline), so reporting
 * from AnalyticsListener.onLoadError alone produces false alarms. */
internal class PlaybackOutageTracker {
    private var pendingContext: String? = null
    private var reported = false

    val isPending: Boolean
        get() = pendingContext != null

    fun onLoadError(context: String, playbackState: Int): String? {
        if (pendingContext == null) pendingContext = context
        return reportIfBuffering(playbackState)
    }

    fun onPlaybackStateChanged(playbackState: Int): String? = reportIfBuffering(playbackState)

    fun onLoadCompleted() {
        pendingContext = null
        reported = false
    }

    private fun reportIfBuffering(playbackState: Int): String? {
        val context = pendingContext ?: return null
        if (reported || playbackState != Player.STATE_BUFFERING) return null
        reported = true
        return context
    }
}

internal fun playbackErrorContext(error: PlaybackException, player: Player): String {
    val causes = generateSequence<Throwable>(error) { it.cause }
        .take(6)
        .joinToString(" -> ") { cause ->
            val detail = cause.message?.takeIf { it.isNotBlank() }
            if (detail == null) cause.javaClass.simpleName else "${cause.javaClass.simpleName}: $detail"
        }
    return buildString {
        append("error_code=").append(error.errorCode)
        append("; error_code_name=").append(error.errorCodeName)
        append("; position_ms=").append(player.currentPosition)
        append("; buffered_position_ms=").append(player.bufferedPosition)
        append("; duration_ms=").append(player.duration)
        append("; playback_state=").append(player.playbackState)
        append("; play_when_ready=").append(player.playWhenReady)
        append("; causes=").append(causes)
    }
}

// Media3's own defaults (DEFAULT_BUFFER_FOR_PLAYBACK_MS = 2_500,
// DEFAULT_BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MS = 5_000) size these for a
// real internet path. Our source is a same-device loopback proxy, so the two
// cases are sized differently:
// - Startup and seeks use a tiny buffer so the picture appears quickly.
// - A rebuffer means the network path behind the proxy is not keeping up.
//   Resuming on a sliver of video would stall again at once, so wait for more
//   and trade rapid stop-start playback for fewer, longer pauses (#641).
private const val LOOPBACK_BUFFER_FOR_PLAYBACK_MS = 500
private const val LOOPBACK_BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MS = 5_000

/** The video player's buffering policy. Min/max stay at Media3's defaults
 * since those bound steady-state memory use. */
@androidx.annotation.OptIn(UnstableApi::class)
internal fun loopbackLoadControl(): DefaultLoadControl = DefaultLoadControl.Builder()
    .setBufferDurationsMs(
        DefaultLoadControl.DEFAULT_MIN_BUFFER_MS,
        DefaultLoadControl.DEFAULT_MAX_BUFFER_MS,
        LOOPBACK_BUFFER_FOR_PLAYBACK_MS,
        LOOPBACK_BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MS,
    )
    .build()

// Media3's own default (AdaptiveTrackSelection.DEFAULT_MIN_DURATION_FOR_QUALITY_INCREASE_MS
// = 10_000) let quality bounce back up after only ten seconds of recovered
// bandwidth, rapidly reselecting renditions whenever the estimate hovered
// near a rendition boundary (#67). Widening the hold to 30s only gates
// *increases* — a further downgrade is never delayed, since that path
// reacts to the current bandwidth estimate rather than this cooldown.
private const val QUALITY_INCREASE_HOLD_MS = 30_000

/** Owns the active video player plus at most one paused, buffering successor.
 * The pool lives across UiState.Player-to-UiState.Player recompositions, which
 * lets [activate] promote the exact preloaded ExoPlayer instead of throwing
 * away its buffer during the state handoff. */
@androidx.annotation.OptIn(UnstableApi::class)
internal class VideoPlayerPool(context: Context) {
    private val appContext = context.applicationContext
    private var activeSessionId: String? = null
    private var activePlayer: ExoPlayer? = null
    private var preloadedSessionId: String? = null
    private var preloadedPlayer: ExoPlayer? = null
    private val audioSinkEncodings = mutableMapOf<ExoPlayer, Int>()

    fun audioSinkEncoding(player: ExoPlayer): Int? = audioSinkEncodings[player]

    fun activate(config: PlaybackPlayerConfig, startPaused: Boolean = false): ExoPlayer {
        // activeSessionId/activePlayer are always set together (see release()
        // below), so this null check should never trip — but this runs
        // synchronously inside a Compose `remember` block with no coroutine
        // or try/catch around it (#358: an unguarded checkNotNull here would
        // hard-crash the whole app on the very next episode transition
        // instead of just losing the buffered player). Recreate rather than
        // throw if the invariant is ever violated.
        if (activeSessionId == config.sessionId) {
            activePlayer?.let { return it }
        }

        var player = if (preloadedSessionId == config.sessionId) {
            preloadedSessionId = null
            preloadedPlayer.also { preloadedPlayer = null } ?: createPlayer(config, playWhenReady = !startPaused)
        } else {
            createPlayer(config, playWhenReady = !startPaused)
        }
        // A preload can fail while it has no UI listener. Recreate from the
        // still-valid negotiated URL on promotion so the active listener gets
        // a normal retry/error path instead of inheriting a silent terminal
        // player state.
        if (player.playerError != null) {
            player.release()
            player = createPlayer(config, playWhenReady = !startPaused)
        }
        activeSessionId = config.sessionId
        activePlayer = player
        player.playWhenReady = !startPaused
        return player
    }

    fun preload(config: PlaybackPlayerConfig) {
        if (activeSessionId == config.sessionId || preloadedSessionId == config.sessionId) return
        releasePreloaded()
        preloadedSessionId = config.sessionId
        preloadedPlayer = createPlayer(config, playWhenReady = false)
    }

    fun release(player: ExoPlayer) {
        if (activePlayer === player) {
            activePlayer = null
            activeSessionId = null
        }
        if (preloadedPlayer === player) {
            preloadedPlayer = null
            preloadedSessionId = null
        }
        audioSinkEncodings.remove(player)
        player.release()
    }

    fun releasePreloaded() {
        preloadedPlayer?.let(audioSinkEncodings::remove)
        preloadedPlayer?.release()
        preloadedPlayer = null
        preloadedSessionId = null
    }

    private fun createPlayer(config: PlaybackPlayerConfig, playWhenReady: Boolean): ExoPlayer {
        // The HTTP URL is loopback, so Media3's network-type-based initial
        // estimate describes the TV's Wi-Fi rather than the media server's
        // constrained uplink. Start conservatively; segment transfer samples
        // will replace this estimate as playback proceeds.
        val initialBitrate = config.maxBitrate.coerceIn(250_000L, 2_000_000L)
        val bandwidthMeter = DefaultBandwidthMeter.Builder(appContext)
            .setInitialBitrateEstimate(initialBitrate)
            .build()
        // Widen the quality-increase hold from Media3's 10s default to 30s
        // (see QUALITY_INCREASE_HOLD_MS) so a downgraded rendition sticks
        // for at least that long before ExoPlayer switches back up. Further
        // downgrades on continued/worsening bandwidth are unaffected.
        val trackSelector = DefaultTrackSelector(
            appContext,
            AdaptiveTrackSelection.Factory(
                QUALITY_INCREASE_HOLD_MS,
                AdaptiveTrackSelection.DEFAULT_MAX_DURATION_FOR_QUALITY_DECREASE_MS,
                AdaptiveTrackSelection.DEFAULT_MIN_DURATION_TO_RETAIN_AFTER_DISCARD_MS,
                AdaptiveTrackSelection.DEFAULT_BANDWIDTH_FRACTION,
            ),
        )
        return ExoPlayer.Builder(appContext)
            .setBandwidthMeter(bandwidthMeter)
            .setTrackSelector(trackSelector)
            .setLoadControl(loopbackLoadControl())
            .setMediaSourceFactory(serverOfflineMediaSourceFactory(appContext))
            // The native controller's rewind/fast-forward buttons use the
            // same 15-second step as the remote (#498).
            .setSeekBackIncrementMs(PLAYBACK_SEEK_STEP_MS)
            .setSeekForwardIncrementMs(PLAYBACK_SEEK_STEP_MS)
            .buildWithAudioFocus(C.AUDIO_CONTENT_TYPE_MOVIE)
            .apply {
            // Register before initial preparation because this player may be preloaded
            // and initialize its AudioTrack before PlayerScreen is composed.
            addAnalyticsListener(object : AnalyticsListener {
                override fun onAudioTrackInitialized(
                    eventTime: AnalyticsListener.EventTime,
                    config: AudioSink.AudioTrackConfig,
                ) {
                    audioSinkEncodings[this@apply] = config.encoding
                }

                override fun onAudioTrackReleased(
                    eventTime: AnalyticsListener.EventTime,
                    config: AudioSink.AudioTrackConfig,
                ) {
                    audioSinkEncodings.remove(this@apply)
                }
            })
            // Direct-play containers may expose several embedded audio tracks.
            // Prefer English when it is tagged, while Media3 naturally falls
            // back to the container default when no English track exists.
            // setPreferredTextLanguages keeps that same English-first order
            // for whichever subtitle track the viewer later turns on, but by
            // itself it also makes DefaultTrackSelector auto-select a
            // matching text track — the exact "subtitles defaulted to ON"
            // complaint in #55 — so text tracks are additionally disabled by
            // type below and only re-enabled when the viewer explicitly
            // picks one via the pause-screen picker or native subtitle
            // control (see selectSubtitleTrack).
            trackSelectionParameters = trackSelectionParameters
                .buildUpon()
                .setPreferredAudioLanguages("en", "eng")
                .setPreferredTextLanguages("en", "eng")
                .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true)
                .build()
            // Real bug, found live (#55): Media3's subtitle button/settings
            // submenu (which is where the built-in "Off" option lives) stays
            // hidden unless explicitly requested, and every subtitle track
            // used to be flagged SELECTION_FLAG_DEFAULT, which left Media3's
            // tie-break picking an inconsistent language whenever more than
            // one subtitle track was attached. Subtitles now start disabled
            // (above); the viewer opts in per-track via the native
            // subtitle/settings control or the pause-screen picker instead of
            // one being forced on.
            val subtitleConfigurations = config.subtitles.map { track ->
                MediaItem.SubtitleConfiguration.Builder(Uri.parse(track.path))
                    .setMimeType(MimeTypes.TEXT_VTT)
                    .setLanguage(track.language)
                    .setLabel(track.label)
                    .build()
            }
            setMediaItem(
                MediaItem.Builder()
                    .setUri(Uri.parse(config.url))
                    .setMediaId(config.title)
                    .setSubtitleConfigurations(subtitleConfigurations)
                    .build(),
            )
            if (config.resumePositionSecs > 0) {
                seekTo((config.resumePositionSecs * 1000).toLong())
            }
            this.playWhenReady = playWhenReady
            prepare()
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
fun PlayerScreen(
    sessionId: String,
    url: String,
    title: String,
    playbackMode: PlaybackMode,
    resumePositionSecs: Double,
    positionOffsetSecs: Double,
    mediaDurationSecs: Double?,
    maxBitrate: Long,
    subtitles: List<SubtitleTrack>,
    entry: MergedEntry,
    recommendations: List<MergedEntry>,
    artworkUrl: (MergedEntry) -> String?,
    hasNext: Boolean,
    nextTitle: String?,
    nextArtworkUrl: String?,
    preloadedNext: PreparedEpisodePlayback?,
    /** Opens straight into [PauseOverlay] instead of autoplaying — set for
     * "Continue Watching" taps, so the viewer sees where they left off (cast,
     * synopsis, "More like this") and presses Resume deliberately rather than
     * being dropped straight back into mid-scene audio/video. */
    startPaused: Boolean = false,
    onBack: () -> Unit,
    onPositionUpdate: (positionSecs: Double, durationSecs: Double) -> Unit,
    onContinue: () -> Unit,
    onPlayRecommendation: (MergedEntry) -> Unit,
    onPreloadNext: () -> Unit,
    /** Restarts the stream at a seek target the current HLS window does not
     * contain. `startPaused` is true when the viewer was paused, so a pause-
     * screen rewind/fast-forward does not resume playback. */
    onSeekOutsideBuffer: (positionSecs: Double, startPaused: Boolean) -> Unit,
    onPlaybackSessionExpired: (positionSecs: Double, context: String?) -> Unit,
    onServerOffline: (context: String?) -> Unit,
    onPlaybackRuntimeError: (message: String, context: String?) -> Unit,
    onPlaybackBuffering: () -> Unit,
    onPlaybackQualityReduced: () -> Unit,
    onReportProblem: (MergedEntry, ProblemReportCategory) -> Unit,
    /** Pause screen's Seasons button: back to the show's seasons with the
     * paused episode focused. Null hides the button (movies, unbrowsable). */
    onShowSeasons: (() -> Unit)? = null,
    /** Stops anything still on its way from starting by itself after the HDMI
     * output was removed (#692), or another app took the sound (#691). */
    onHoldPendingPlayback: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    val audioLanguagePreferences = remember(context) {
        AndroidAudioLanguagePreferenceStore(context)
    }
    val audioBoostStore = remember(context) { AndroidAudioBoostStore(context) }
    var audioBoostLevel by remember { mutableStateOf(audioBoostStore.get()) }
    val episodeShowTitle = remember(entry.entry.kind, entry.entry.showTitle) {
        entry.entry.showTitle?.trim()?.takeIf {
            entry.entry.kind == MediaKind.EPISODE && it.isNotEmpty()
        }
    }
    var showContinuePrompt by remember(sessionId) { mutableStateOf(false) }
    // Covers the gap between "screen opened" and "a frame is actually up" —
    // negotiation already succeeded by the time this screen exists, but the
    // player still has to buffer its first segment(s) over the peer proxy,
    // which visibly took long enough on real hardware to look broken with
    // nothing on screen but a black box. Keyed on sessionId so autoplaying
    // into a preloaded next episode shows it again only when that player has
    // not already reached READY during the countdown.
    val playerPool = remember(context) { VideoPlayerPool(context) }
    val player = remember(playerPool, sessionId) {
        playerPool.activate(
            PlaybackPlayerConfig(
                sessionId = sessionId,
                url = url,
                title = title,
                maxBitrate = maxBitrate,
                subtitles = subtitles,
                resumePositionSecs = resumePositionSecs,
            ),
            startPaused = startPaused,
        )
    }
    PausePlayerWhenAppBackgrounded(player) {
        val positionSecs = positionOffsetSecs + player.currentPosition.coerceAtLeast(0L) / 1000.0
        val durationSecs = player.duration.takeIf { it != C.TIME_UNSET }
            ?.let { positionOffsetSecs + it / 1000.0 }
            ?: 0.0
        onPositionUpdate(positionSecs, durationSecs)
    }
    var pausedForHdmi by remember(player) { mutableStateOf(false) }
    var continueCountdownHeld by remember(sessionId) { mutableStateOf(false) }
    var audioBoostStatus by remember(player) { mutableStateOf("Unavailable: audio output not ready") }
    var isLoading by remember(sessionId) { mutableStateOf(player.playbackState != Player.STATE_READY) }
    var hasStartedPlayback by remember(sessionId) {
        // A preloaded next episode can already be READY when it is promoted,
        // so it may never emit another initial READY callback to this screen.
        mutableStateOf(player.playbackState == Player.STATE_READY)
    }
    val playbackOutage = remember(sessionId) { PlaybackOutageTracker() }
    val scrubSeek = remember(sessionId) { ScrubSeekState() }
    val pendingScrub = scrubSeek.pendingTarget
    val displayedScrub = scrubSeek.displayedTarget
    var lastSeekStepEventTimeMs by remember(sessionId) { mutableStateOf<Long?>(null) }
    var scrubPreview by remember(sessionId) { mutableStateOf<ImageBitmap?>(null) }
    val scrubPreviewFrames = remember(sessionId, url, playbackMode) {
        if (supportsScrubPreview(playbackMode, url)) ScrubPreviewFrames(url) else null
    }
    DisposableEffect(scrubPreviewFrames) {
        onDispose { scrubPreviewFrames?.close() }
    }
    var showPauseOverlay by remember(sessionId) { mutableStateOf(!player.playWhenReady) }
    // Another app has the sound, for good (until the viewer plays again) or
    // briefly. Up next must not count down meanwhile: starting the next
    // episode would take the sound back (#691).
    var soundTaken by remember(sessionId) { mutableStateOf(false) }
    var soundBorrowed by remember(sessionId) { mutableStateOf(false) }
    var consumeSurfaceSelectKeyUp by remember(sessionId) { mutableStateOf(false) }
    var offeredIntro by remember(sessionId) { mutableStateOf<SkipSegment?>(null) }
    var dismissedIntro by remember(sessionId) { mutableStateOf<SkipSegment?>(null) }
    // Movie "Skip credits" offer (#483): jumps to the end of the CREDITS
    // marker, where a post-credits scene would start. Shares the Skip intro
    // button slot, so the two are never shown together (intro wins).
    var offeredPostCredits by remember(sessionId) { mutableStateOf<SkipSegment?>(null) }
    var dismissedPostCredits by remember(sessionId) { mutableStateOf<SkipSegment?>(null) }
    // Credits-triggered "Play Next Episode" (#80): non-null while the active
    // continue prompt was popped because playback entered this CREDITS
    // segment, rather than from STATE_ENDED — see playbackBackAction and the
    // ContinueOverlay call site below for how that changes Cancel/Back.
    // dismissedCreditsSegment stops a cancelled offer from immediately
    // reappearing on the very next poll while still inside the same segment.
    var continuePromptCreditsSegment by remember(sessionId) { mutableStateOf<SkipSegment?>(null) }
    var dismissedCreditsSegment by remember(sessionId) { mutableStateOf<SkipSegment?>(null) }
    // Netflix-style "which section is this" label — Recap/Credits get a
    // plain badge (no skip action; Recap is short and Credits is already
    // near the Continue/next-episode flow), while Intro keeps its dedicated
    // Skip button below instead of duplicating into this badge too.
    var sectionLabel by remember(sessionId) { mutableStateOf<String?>(null) }
    var trackAvailability by remember(sessionId) {
        mutableStateOf(trackAvailability(player.currentTracks))
    }
    var initialAudioPreferenceApplied by remember(sessionId) { mutableStateOf(false) }
    LaunchedEffect(player, trackAvailability.audioTracks, episodeShowTitle) {
        if (!initialAudioPreferenceApplied) {
            val savedLanguage = episodeShowTitle?.let(audioLanguagePreferences::get)
            val preferredTrack = preferredAudioTrack(trackAvailability.audioTracks, savedLanguage)
            preferredTrack?.let { preferred ->
                initialAudioPreferenceApplied = true
                if (!preferred.isSelected) selectAudioTrack(player, preferred)
            }
        }
    }
    val normalMaxVideoBitrate = remember(player) { player.trackSelectionParameters.maxVideoBitrate }
    var bufferingQualityRecoveryGeneration by remember(sessionId) { mutableStateOf(0L) }

    fun reduceBufferingQuality() {
        val currentCap = player.trackSelectionParameters.maxVideoBitrate
        val recoveryCap = bufferingRecoveryVideoBitrateCap(
            selectedVideoBitrate = player.videoFormat?.bitrate,
            negotiatedMaxBitrate = maxBitrate,
            currentMaxVideoBitrate = currentCap,
        ) ?: return
        if (recoveryCap >= currentCap) return
        player.trackSelectionParameters = player.trackSelectionParameters
            .buildUpon()
            .setMaxVideoBitrate(recoveryCap)
            .build()
        bufferingQualityRecoveryGeneration += 1L
        onPlaybackQualityReduced()
    }

    // Each excessive-buffering transition immediately constrains adaptive
    // selection to 80% of the active rendition. Re-entering BUFFERING after a
    // recovery tightens the cap again when Media3 has already stepped down,
    // and restarts this 30-second hold. Restore only the video ceiling so any
    // audio/subtitle choice made while recovering remains intact.
    // The 30-second hold begins only once playback is READY again. Remaining
    // in or returning to BUFFERING cancels the countdown, preventing the old
    // ceiling from being restored while the connection is still struggling.
    LaunchedEffect(player, bufferingQualityRecoveryGeneration, isLoading) {
        if (bufferingQualityRecoveryGeneration == 0L || isLoading) return@LaunchedEffect
        delay(BUFFERING_QUALITY_RECOVERY_MS)
        if (player.playbackState != Player.STATE_READY || isLoading) return@LaunchedEffect
        player.trackSelectionParameters = player.trackSelectionParameters
            .buildUpon()
            .setMaxVideoBitrate(normalMaxVideoBitrate)
            .build()
    }

    // A new HLS show used to remain at its negotiated ceiling for the entire
    // startup wait because quality recovery required a previously rendered
    // frame. Give normal startup a brief chance, then step down if it is still
    // buffering. Direct play and deliberately paused playback remain exempt.
    LaunchedEffect(player, sessionId, playbackMode, hasStartedPlayback, showPauseOverlay) {
        if (
            !shouldStartStartupQualityRecovery(
                player.playbackState,
                hasStartedPlayback,
                player.playWhenReady,
                playbackMode,
            )
        ) return@LaunchedEffect
        delay(STARTUP_BUFFERING_QUALITY_RECOVERY_MS)
        if (
            shouldStartStartupQualityRecovery(
                player.playbackState,
                hasStartedPlayback,
                player.playWhenReady,
                playbackMode,
            )
        ) {
            reduceBufferingQuality()
        }
    }

    // Keep the video surface visible while Media3 waits for data. The global
    // toast host is layered above this screen, so each transition into a
    // loading state reports buffering without replacing the picture with a
    // second, full-screen loading experience. The report is held back until the
    // wait has lasted BUFFERING_NOTIFICATION_DELAY_MS so brief stalls that
    // recover on their own never surface a toast — leaving the loading state
    // cancels this effect before the delay elapses.
    LaunchedEffect(sessionId, isLoading) {
        if (!isLoading) return@LaunchedEffect
        delay(BUFFERING_NOTIFICATION_DELAY_MS)
        onPlaybackBuffering()
    }

    // Negotiation finishes asynchronously during the Continue countdown.
    // Preparing with playWhenReady=false makes Media3 fetch and buffer the
    // next stream without advancing away from the ended episode. When the
    // ViewModel promotes this session, activate() returns this same player
    // instance instead of creating one with an empty buffer.
    LaunchedEffect(preloadedNext?.sessionId) {
        if (preloadedNext == null) {
            playerPool.releasePreloaded()
        } else {
            playerPool.preload(preloadedNext.toPlayerConfig())
        }
    }
    DisposableEffect(playerPool) {
        onDispose { playerPool.releasePreloaded() }
    }
    // An EVENT HLS playlist grows as ffmpeg produces segments, so its native
    // Media3 timeline ends at the generated/buffered edge rather than at the
    // end of the movie. Present the catalog's probed full duration to the
    // controller. Seeks inside the generated window stay local; seeks beyond
    // it ask the ViewModel to replace this session with one transcoding from
    // the requested absolute position. Direct play uses the same full-length
    // display but continues to seek normally through HTTP Range requests.
    val controllerPlayer = remember(player, playbackMode, positionOffsetSecs, mediaDurationSecs) {
        FullDurationPlayer(
            delegate = player,
            catalogDurationMs = mediaDurationSecs
                ?.takeIf { it.isFinite() && it > 0.0 }
                ?.let { (it * 1000.0).toLong() },
            positionOffsetMs = (positionOffsetSecs * 1000.0).toLong(),
            restartOutsideAvailableWindow = playbackMode == PlaybackMode.HLS,
            onRestartAt = { positionMs, startPaused -> onSeekOutsideBuffer(positionMs / 1000.0, startPaused) },
        )
    }
    // Each new target restarts the quiet window so a burst commits one seek.
    LaunchedEffect(controllerPlayer, scrubSeek, pendingScrub) {
        val target = pendingScrub ?: return@LaunchedEffect
        val positionMs = scrubSeek.takeTargetAfterQuiet(target) ?: return@LaunchedEffect
        try {
            controllerPlayer.seekTo(positionMs)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: IllegalStateException) {
            onPlaybackRuntimeError("Unable to seek in this video", null)
        }
    }
    // The displayed target owns its timeout even if the controller changes
    // or the seek fails. A new target gets its own full quiet/linger window.
    LaunchedEffect(scrubSeek, displayedScrub) {
        displayedScrub?.let { scrubSeek.dismissAfterTimeout(it) }
    }
    // Rewind/fast-forward steps (#498): 15 seconds per press, and per paced
    // key-repeat while the button is held. seekStepAccepted applies that
    // pacing; queueSeekBy moves the coalesced target and the scrub
    // overlay, and the real seek commits in the effect above.
    fun seekStepAccepted(event: KeyEvent): Boolean {
        if (!shouldApplySeekStep(event.repeatCount, event.eventTime, lastSeekStepEventTimeMs)) return false
        lastSeekStepEventTimeMs = event.eventTime
        return true
    }
    fun knownDurationMs(): Long? = controllerPlayer.scrubDurationMs().takeIf { it != C.TIME_UNSET && it > 0L }
    fun queueSeekBy(deltaMs: Long) {
        scrubSeek.queue(
            coalescedSeekTargetMs(
                scrubSeek.pendingTarget?.positionMs,
                controllerPlayer.currentPosition,
                deltaMs,
                knownDurationMs(),
            ),
        )
    }
    // Pause-screen rewind/fast-forward uses the same 15s coalesced seek as
    // the playing surface. Seeking does not resume playback.
    fun seekFromPause(deltaMs: Long, event: KeyEvent?) {
        val nowMs = android.os.SystemClock.uptimeMillis()
        if (!pauseTransportPressShouldSeek(event, nowMs, lastSeekStepEventTimeMs)) return
        lastSeekStepEventTimeMs = event?.eventTime ?: nowMs
        queueSeekBy(deltaMs)
    }
    var playbackPositionMs by remember(sessionId) {
        mutableStateOf(controllerPlayer.currentPosition.coerceAtLeast(0L))
    }
    // Decodes a scene preview for the latest scrub target. collectLatest
    // drops targets the viewer has already scrubbed past, so a held button
    // shows the most recent frame the decoder could keep up with.
    LaunchedEffect(scrubPreviewFrames) {
        val frames = scrubPreviewFrames ?: return@LaunchedEffect
        snapshotFlow { scrubSeek.pendingTarget?.positionMs }.collectLatest { target ->
            if (target == null) {
                scrubPreview = null
                return@collectLatest
            }
            frames.frameAt(target)?.let { scrubPreview = it.asImageBitmap() }
        }
    }
    // Media3 has no continuous playhead callback, so sample the lightweight
    // in-process position while video is running. The offer appears at most
    // once per marker, for ten seconds, and remains dismissed after a click
    // or timeout until playback reaches another intro marker.
    LaunchedEffect(player, entry.fingerprint) {
        while (true) {
            val segmentsVisible = !isLoading && !showPauseOverlay && !showContinuePrompt
            // Intentionally NOT gated on segmentsVisible: startup rebuffering
            // must not wipe a still-valid "Skip intro" offer (#102). The
            // button itself stays hidden behind the pause/continue overlays
            // at its call site.
            offeredIntro = nextIntroOffer(
                segments = entry.entry.skipSegments,
                positionMs = controllerPlayer.currentPosition,
                isEpisode = entry.entry.kind == MediaKind.EPISODE,
                current = offeredIntro,
                dismissed = dismissedIntro,
            )
            offeredPostCredits = nextPostCreditsOffer(
                segments = entry.entry.skipSegments,
                positionMs = controllerPlayer.currentPosition,
                durationMs = controllerPlayer.duration.takeIf { it != C.TIME_UNSET } ?: 0L,
                isMovie = entry.entry.kind == MediaKind.MOVIE,
                current = offeredPostCredits,
                dismissed = dismissedPostCredits,
            )
            // Popped the moment playback enters a CREDITS marker, instead of
            // waiting for STATE_ENDED (#80). Guarded on segmentsVisible so it
            // never fires while some other overlay (pause, an already-shown
            // continue prompt) is up, and on identity against
            // dismissedCreditsSegment so cancelling the offer doesn't
            // re-trigger it on the very next poll of the same segment.
            // controllerPlayer.duration is the real runtime, or TIME_UNSET
            // for an HLS session the catalog has no runtime for. It is never
            // the growing EVENT window, so an unknown runtime gives 0 here,
            // the guard rejects every marker, and Up next waits for
            // STATE_ENDED.
            val position = controllerPlayer.currentPosition
            val durationMs = controllerPlayer.duration.takeIf { it != C.TIME_UNSET } ?: 0L
            val creditsNow = creditsUpNextSegment(entry.entry.skipSegments, position, durationMs)
            if (entry.entry.kind == MediaKind.EPISODE && hasNext && segmentsVisible) {
                if (creditsNow != null && creditsNow != dismissedCreditsSegment) {
                    continuePromptCreditsSegment = creditsNow
                    showContinuePrompt = true
                    onPreloadNext()
                }
            }
            sectionLabel = if (!segmentsVisible) {
                null
            } else {
                // A closed credits marker keeps the label wherever it sits
                // (a movie's credits before a post-credits scene). An
                // open-ended one only gets it inside the trusted window.
                when {
                    activeSkipSegment(entry.entry.skipSegments, position, SkipSegmentKind.RECAP) != null -> "Recap"
                    creditsNow != null -> "Credits"
                    activeSkipSegment(entry.entry.skipSegments, position, SkipSegmentKind.CREDITS) != null -> "Credits"
                    else -> null
                }
            }
            delay(INTRO_POSITION_POLL_MS)
        }
    }
    // Samples the playhead for the pause screen's playback bar. Kept out of
    // the skip-marker loop above so the bar's position never feeds into the
    // intro, credits, or Up next decisions made there.
    LaunchedEffect(controllerPlayer, sessionId) {
        while (true) {
            playbackPositionMs = controllerPlayer.currentPosition.coerceAtLeast(0L)
            delay(INTRO_POSITION_POLL_MS)
        }
    }
    LaunchedEffect(offeredIntro, isLoading) {
        val segment = offeredIntro ?: return@LaunchedEffect
        // Don't spend the ten-second window while the picture is still
        // buffering — the countdown restarts once playback is actually up.
        if (isLoading) return@LaunchedEffect
        delay(SKIP_INTRO_OFFER_MS)
        if (offeredIntro == segment) {
            dismissedIntro = segment
            offeredIntro = null
        }
    }
    LaunchedEffect(offeredPostCredits, isLoading) {
        val segment = offeredPostCredits ?: return@LaunchedEffect
        if (isLoading) return@LaunchedEffect
        delay(SKIP_INTRO_OFFER_MS)
        if (offeredPostCredits == segment) {
            dismissedPostCredits = segment
            offeredPostCredits = null
        }
    }
    val playerView = remember(context) {
        PlayerView(context).apply {
            useController = true
            // Real bug, found live (#55): Media3's subtitle button/settings
            // submenu (which is where the built-in "Off" option lives) stays
            // hidden unless explicitly requested — off by default. Without
            // this, viewers had no reachable control to disable subtitles or
            // switch tracks during active playback.
            setShowSubtitleButton(true)
            applySwarmPlaybackControlColors(this)
        }
    }
    val playerViewFocusable = remember(playerView) { playerView.isFocusable }
    val playerViewDescendantFocusability = remember(playerView) { playerView.descendantFocusability }
    // Focus target for the bare, playing video surface. Requested through
    // Compose (not the native View) so the surface's onPreviewKeyEvent regains
    // ownership of Select after the native controller — whose buttons sit
    // outside the Compose focus tree — releases it (#154).
    val videoSurfaceFocusRequester = remember { FocusRequester() }
    val reclaimVideoSurfaceFocus: () -> Unit = {
        playerView.hideController()
        playerView.requestFocus()
        // The requester is not attached until the surface enters composition;
        // an early controller-hide callback must not crash playback over it.
        runCatching { videoSurfaceFocusRequester.requestFocus() }
        Unit
    }
    // The native controller hangs onto D-pad focus after it disappears — on
    // its own timeout just as much as via Back — leaving Select landing on an
    // invisible transport button until Back dislodges it. Pull focus back to
    // the video surface every time the controller hides while playback (not a
    // Compose overlay) should own the remote (#154).
    val overlayOwnsFocus by rememberUpdatedState(
        showPauseOverlay || showContinuePrompt || offeredIntro != null || offeredPostCredits != null,
    )
    DisposableEffect(playerView) {
        val listener = PlayerView.ControllerVisibilityListener { visibility ->
            if (shouldReclaimSurfaceFocusOnControllerHidden(
                    controllerVisible = visibility == View.VISIBLE,
                    overlayOwnsFocus = overlayOwnsFocus,
                )
            ) {
                reclaimVideoSurfaceFocus()
            }
        }
        playerView.setControllerVisibilityListener(listener)
        onDispose {
            playerView.setControllerVisibilityListener(
                null as PlayerView.ControllerVisibilityListener?,
            )
        }
    }
    // Back dismisses the scrub bar or native controls before it affects the
    // video. From the bare playing surface it pauses; from the Compose pause
    // or Continue overlay it exits to the screen/card playback came from.
    BackHandler(
        onBack = {
            when (
                playbackBackAction(
                    showPauseOverlay = showPauseOverlay,
                    showContinuePrompt = showContinuePrompt,
                    controlsVisible = playerView.isControllerFullyVisible,
                    continuePromptDismissable = continuePromptCreditsSegment != null,
                    scrubOverlayVisible = scrubSeek.displayedTarget != null,
                )
            ) {
                PlaybackBackAction.EXIT -> onBack()
                PlaybackBackAction.DISMISS_CONTINUE_PROMPT -> {
                    showContinuePrompt = false
                    continuePromptCreditsSegment?.let { dismissedCreditsSegment = it }
                    continuePromptCreditsSegment = null
                }
                PlaybackBackAction.HIDE_CONTROLS -> reclaimVideoSurfaceFocus()
                PlaybackBackAction.DISMISS_SCRUB -> scrubSeek.dismiss()
                PlaybackBackAction.PAUSE -> player.pause()
            }
        },
    )
    OnHdmiOutputRemoved {
        pausedForHdmi = true
        // The countdown may already have run out and be waiting for the next
        // episode's stream.
        onHoldPendingPlayback?.invoke()
        // "Up next" must not start the next episode with nobody watching. A
        // credits offer comes back after Resume; at the true end it stays up
        // (or comes back) without counting down.
        if (showContinuePrompt && continuePromptCreditsSegment != null) {
            showContinuePrompt = false
            continuePromptCreditsSegment = null
        } else if (showContinuePrompt || (hasNext && player.playbackState == Player.STATE_ENDED)) {
            continueCountdownHeld = true
            showContinuePrompt = true
        }
    }
    val skipIntroFocusRequester = remember(sessionId) { FocusRequester() }
    LaunchedEffect(sessionId, playerView, showPauseOverlay, showContinuePrompt, offeredIntro, offeredPostCredits) {
        if ((offeredIntro != null || offeredPostCredits != null) && !showPauseOverlay && !showContinuePrompt) {
            skipIntroFocusRequester.requestFocus()
        } else if (!showPauseOverlay && !showContinuePrompt) {
            // PlayerView is deliberately reused across episode handoffs. Its
            // native controller can still own focus after the ended episode's
            // Continue overlay disappears, even when that controller is no
            // longer visibly rendered. Reset both controller visibility and
            // focus for every new session so the next Select reaches the bare
            // video surface immediately instead of needing Back to dislodge
            // the stale controller (#154).
            reclaimVideoSurfaceFocus()
        }
    }
    // Audio effect attachment is session-scoped. Rebuild it whenever the
    // selected level or ExoPlayer audio session changes (including track/sink
    // recreation); failures are exposed to accessibility and logged without secrets.
    // Keep the last observed output encoding with the player so changing only
    // the boost level does not forget the still-active AudioTrack configuration.
    var sinkEncoding by remember(player) { mutableStateOf(playerPool.audioSinkEncoding(player)) }
    DisposableEffect(player, audioBoostLevel) {
        var enhancer: LoudnessEnhancer? = null
        // Encoding the audio sink actually opened with. A compressed encoding means
        // bitstream passthrough, where PCM effects never see the samples; decoded
        // output is always linear PCM even when the source track is AC3/E-AC3/DTS.
        fun attach(sessionId: Int) {
            enhancer?.let { old -> runCatching { old.release() } }
            enhancer = null
            if (audioBoostLevel == 0) {
                audioBoostStatus = "Off"
                return
            }
            if (sessionId == C.AUDIO_SESSION_ID_UNSET || sessionId <= 0) {
                audioBoostStatus = "Unavailable: audio session not ready"
                return
            }
            val encoding = when (sinkEncoding) {
                null -> {
                    audioBoostStatus = "Unavailable: audio output not ready"
                    android.util.Log.i("SwarmAudioBoost", "unavailable output=unknown level_db=$audioBoostLevel session_id=$sessionId")
                    return
                }
                else -> sinkEncoding!!
            }
            val passthrough = !Util.isEncodingLinearPcm(encoding)
            if (passthrough) {
                audioBoostStatus = audioBoostStatusFor(audioBoostLevel, sessionId, passthrough = true)
                android.util.Log.i("SwarmAudioBoost", "unavailable output=passthrough level_db=$audioBoostLevel session_id=$sessionId")
                return
            }
            var candidate: LoudnessEnhancer? = null
            try {
                val created = LoudnessEnhancer(sessionId).apply {
                    setTargetGain(audioBoostGainMillibels(audioBoostLevel))
                    enabled = true
                }
                candidate = created
                check(created.hasControl() && created.enabled) {
                    "AudioEffect did not retain control or enablement"
                }
                enhancer = created
                audioBoostStatus = audioBoostStatusFor(audioBoostLevel, sessionId, passthrough = false)
                android.util.Log.i("SwarmAudioBoost", "enabled level_db=$audioBoostLevel session_id=$sessionId")
            } catch (error: Exception) {
                audioBoostStatus = AUDIO_BOOST_UNAVAILABLE_STATUS
                android.util.Log.w("SwarmAudioBoost", "activation failed level_db=$audioBoostLevel session_id=$sessionId", error)
                runCatching { enhancer?.release() }
                runCatching { candidate?.release() }
                enhancer = null
            }
        }
        attach(player.audioSessionId)
        val listener = object : Player.Listener {
            override fun onAudioSessionIdChanged(audioSessionId: Int) = attach(audioSessionId)
        }
        val sinkListener = object : AnalyticsListener {
            override fun onAudioTrackInitialized(eventTime: AnalyticsListener.EventTime, config: AudioSink.AudioTrackConfig) {
                sinkEncoding = config.encoding
                attach(player.audioSessionId)
            }
            override fun onAudioTrackReleased(eventTime: AnalyticsListener.EventTime, config: AudioSink.AudioTrackConfig) {
                sinkEncoding = null
                enhancer?.let { old -> runCatching { old.release() } }
                enhancer = null
                if (audioBoostLevel > 0) {
                    audioBoostStatus = "Unavailable: audio output not ready"
                    android.util.Log.i("SwarmAudioBoost", "unavailable output=transition level_db=$audioBoostLevel session_id=${player.audioSessionId}")
                }
            }
        }
        player.addListener(listener)
        player.addAnalyticsListener(sinkListener)
        onDispose {
            player.removeListener(listener)
            player.removeAnalyticsListener(sinkListener)
            runCatching { enhancer?.release() }
        }
    }

    // Flush the resume position on a heartbeat, not just on dispose: if the
    // TV loses power outright (#77) or the process is otherwise killed, the
    // Compose disposal in the DisposableEffect below never runs, so without
    // this the persisted position would stay stuck wherever it was at the
    // last normal exit rather than near the true last-watched point.
    LaunchedEffect(player, entry.fingerprint) {
        while (true) {
            delay(PERIODIC_POSITION_SAVE_MS)
            if (!player.isPlaying) continue
            val positionSecs = positionOffsetSecs + player.currentPosition / 1000.0
            val durationSecs = player.duration.takeIf { it != C.TIME_UNSET }?.let { positionOffsetSecs + it / 1000.0 } ?: 0.0
            onPositionUpdate(positionSecs, durationSecs)
        }
    }

    DisposableEffect(player) {
        val analyticsListener = object : AnalyticsListener {
            override fun onLoadError(
                eventTime: AnalyticsListener.EventTime,
                loadEventInfo: LoadEventInfo,
                mediaLoadData: MediaLoadData,
                error: IOException,
                wasCanceled: Boolean,
            ) {
                if (wasCanceled || !isServerOfflineLoadError(error)) return
                val failureContext =
                    "position_ms=${player.currentPosition}; buffered_position_ms=${player.bufferedPosition}; " +
                        "load_error=${error.javaClass.simpleName}: ${error.message.orEmpty()}"
                playbackOutage.onLoadError(failureContext, player.playbackState)?.let(onServerOffline)
                // Let the buffered picture continue uninterrupted. Report
                // the outage and buffering only once playback actually runs
                // out of media. A successful retry before then stays silent.
                if (player.playbackState == Player.STATE_BUFFERING) isLoading = true
            }

            override fun onLoadCompleted(
                eventTime: AnalyticsListener.EventTime,
                loadEventInfo: LoadEventInfo,
                mediaLoadData: MediaLoadData,
            ) {
                playbackOutage.onLoadCompleted()
                if (player.playbackState == Player.STATE_READY) isLoading = false
            }

        }
        val listener = object : Player.Listener {
            override fun onPlaybackStateChanged(playbackState: Int) {
                // Covers audio (tracks never render a video frame at all,
                // so onRenderedFirstFrame below would never fire for them).
                if (playbackState == Player.STATE_READY) {
                    isLoading = false
                    hasStartedPlayback = true
                }
                playbackOutage.onPlaybackStateChanged(playbackState)?.let(onServerOffline)
                if (playbackState == Player.STATE_BUFFERING && playbackOutage.isPending) {
                    isLoading = true
                }
                // A stall after the viewer already saw a frame is a real
                // mid-playback rebuffer (almost always the bandwidth running
                // out from under the current rendition). Keep the last frame
                // visible and let the loading-state effect surface the toast.
                if (playbackState == Player.STATE_BUFFERING && hasStartedPlayback && !showPauseOverlay) {
                    isLoading = true
                }
                if (
                    shouldStartBufferingQualityRecovery(
                        playbackState = playbackState,
                        hasStartedPlayback = hasStartedPlayback,
                        playWhenReady = player.playWhenReady,
                        playbackMode = playbackMode,
                        hasVideo = player.videoFormat != null,
                    )
                ) {
                    reduceBufferingQuality()
                }
                if (playbackState == Player.STATE_ENDED && hasNext) {
                    // Reached the true end, not just a credits marker (or no
                    // marker exists at all) — Cancel/Back on this prompt must
                    // exit rather than dismiss-and-keep-watching.
                    continuePromptCreditsSegment = null
                    showPauseOverlay = false
                    showContinuePrompt = true
                    onPreloadNext()
                }
            }

            override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                if (playWhenReady) pausedForHdmi = false
                showPauseOverlay = !playWhenReady && player.playbackState != Player.STATE_ENDED
                if (playWhenReady) {
                    soundTaken = false
                } else if (reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS) {
                    soundTaken = true
                    // Mid-credits the episode is now paused, so show the
                    // ordinary paused screen. At the very end there is nothing
                    // to resume: Up next stays, without its countdown.
                    if (player.playbackState != Player.STATE_ENDED) showContinuePrompt = false
                    holdQueuedNextEpisode()
                }
            }

            override fun onPlaybackSuppressionReasonChanged(playbackSuppressionReason: Int) {
                soundBorrowed = playbackSuppressionReason ==
                    Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS
                if (soundBorrowed) holdQueuedNextEpisode()
            }

            /** The countdown may have run out and be waiting for the next
             * episode's stream: take that back, so it cannot start over the
             * other app. At the true end Up next returns, and counts down
             * only once the sound is free. */
            private fun holdQueuedNextEpisode() {
                onHoldPendingPlayback?.invoke()
                if (hasNext && player.playbackState == Player.STATE_ENDED) showContinuePrompt = true
            }

            override fun onTracksChanged(tracks: Tracks) {
                trackAvailability = trackAvailability(tracks)
            }

            // Fires strictly before STATE_READY can be observed for video,
            // so relying on it too (whichever comes first) avoids a brief
            // dead frame between "ready" and pixels actually landing.
            override fun onRenderedFirstFrame() {
                isLoading = false
                hasStartedPlayback = true
            }

            // Runtime failures after negotiation already succeeded (network
            // drop mid-stream, a decoder/codec error) — distinct from, and
            // not caught by, the negotiation-failure path in SwarmViewModel.
            // Playback-triage-worthy either way, so it gets the same report.
            override fun onPlayerError(error: PlaybackException) {
                // Nothing is loading any more, so a paused screen must not
                // look busy while it waits below.
                isLoading = false

                // Playback URLs name a server-side session that is removed
                // after five idle minutes. A long pause therefore makes the
                // next HLS segment/direct-play Range request return 404 even
                // though the asset still exists. Preparing this same URL
                // again can never heal it: negotiate a fresh session at the
                // absolute playhead instead. Other 404s and all other player
                // failures retain the normal reporting path below.
                val holdPaused = pausedForHdmi && !player.playWhenReady
                val expired = player.reopenIfExpired(error, opensPaused = holdPaused) { context ->
                    isLoading = true
                    val positionSecs = positionOffsetSecs + player.currentPosition.coerceAtLeast(0L) / 1000.0
                    onPlaybackSessionExpired(positionSecs, context)
                    if (holdPaused) onHoldPendingPlayback?.invoke()
                }
                if (expired) return

                onPlaybackRuntimeError(
                    "${error.message ?: "Playback failed"} (${error.errorCodeName})",
                    playbackErrorContext(error, player),
                )
            }
        }
        player.addAnalyticsListener(analyticsListener)
        player.addListener(listener)
        onDispose {
            player.removeAnalyticsListener(analyticsListener)
            player.removeListener(listener)
            val positionSecs = positionOffsetSecs + player.currentPosition / 1000.0
            val durationSecs = player.duration.takeIf { it != C.TIME_UNSET }?.let { positionOffsetSecs + it / 1000.0 } ?: 0.0
            onPositionUpdate(positionSecs, durationSecs)
            playerPool.release(player)
        }
    }

    // Letterbox/pillarbox areas around the video frame must be plain black,
    // not the app's own themed background (a dark blue) showing through —
    // this Box had no background of its own, so it inherited whatever was
    // behind it.
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .onPreviewKeyEvent { composeEvent ->
                val event = composeEvent.nativeKeyEvent
                val isSelectKey = event.keyCode == KeyEvent.KEYCODE_DPAD_CENTER ||
                    event.keyCode == KeyEvent.KEYCODE_ENTER ||
                    event.keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER
                // pause() updates playWhenReady immediately, before this
                // gesture's key-up arrives. Remember the matching key-up so
                // it cannot land on the newly focused Resume button and
                // instantly undo the pause.
                if (isSelectKey && consumeSurfaceSelectKeyUp) {
                    if (event.action == KeyEvent.ACTION_UP) consumeSurfaceSelectKeyUp = false
                    return@onPreviewKeyEvent true
                }
                val surfaceAction = videoSurfacePlaybackAction(
                    keyCode = event.keyCode,
                    playWhenReady = player.playWhenReady && !showPauseOverlay && !showContinuePrompt,
                    controlsVisible = playerView.isControllerFullyVisible,
                    // The "Skip intro" button owns focus while it is offered,
                    // so let its key events reach it instead of pausing (#94).
                    surfaceButtonFocused = offeredIntro != null || offeredPostCredits != null,
                )
                if (surfaceAction != null) {
                    if (event.action == KeyEvent.ACTION_DOWN) {
                        when (surfaceAction) {
                            RemotePlaybackAction.SEEK_FORWARD -> if (seekStepAccepted(event)) {
                                queueSeekBy(PLAYBACK_SEEK_STEP_MS)
                            }
                            RemotePlaybackAction.SEEK_BACK -> if (seekStepAccepted(event)) {
                                queueSeekBy(-PLAYBACK_SEEK_STEP_MS)
                            }
                            RemotePlaybackAction.PAUSE -> {
                                consumeSurfaceSelectKeyUp = true
                                player.pause()
                            }
                            else -> Unit
                        }
                    }
                    return@onPreviewKeyEvent true
                }
                val action = remotePlaybackAction(event.keyCode) ?: return@onPreviewKeyEvent false
                if (event.action == KeyEvent.ACTION_DOWN) {
                    when (action) {
                        RemotePlaybackAction.TOGGLE_PLAY_PAUSE -> {
                            if (player.playWhenReady) player.pause() else player.play()
                        }
                        RemotePlaybackAction.PLAY -> player.play()
                        RemotePlaybackAction.PAUSE -> player.pause()
                        RemotePlaybackAction.SEEK_FORWARD -> if (seekStepAccepted(event)) {
                            queueSeekBy(PLAYBACK_SEEK_STEP_MS)
                        }
                        RemotePlaybackAction.SEEK_BACK -> if (seekStepAccepted(event)) {
                            queueSeekBy(-PLAYBACK_SEEK_STEP_MS)
                        }
                        RemotePlaybackAction.SHOW_CONTROLS -> {
                            if (!showPauseOverlay && !showContinuePrompt) {
                                playerView.showController()
                                playerView.requestFocus()
                            }
                        }
                    }
                }
                // Consume the matching key-up too. Otherwise it can land on a
                // newly focused controller/overlay button and click it after
                // the key-down changed playback state or focus.
                true
            },
    ) {
        AndroidView(
            // Compose does not automatically forward TV remote events into
            // an embedded Android View. Make the host focusable and delegate
            // its events so D-pad Select reveals the controller and its
            // play/pause, seek, and settings buttons can receive navigation.
            modifier = Modifier
                .fillMaxSize()
                .testTag(UatTestTags.PLAYER_SURFACE)
                .focusRequester(videoSurfaceFocusRequester)
                .focusProperties { canFocus = !showPauseOverlay }
                .focusable()
                .onKeyEvent {
                    val event = it.nativeKeyEvent
                    // Let Back bubble up to [BackHandler] instead of handing it to
                    // Media3's PlayerView — its embedded PlayerControlView can
                    // swallow the key itself (e.g. while its transport bar is
                    // visible/settling), which silently ate the first Back press
                    // and made pause-on-Back need two clicks every time.
                    if (event.keyCode == KeyEvent.KEYCODE_BACK) false else playerView.dispatchKeyEvent(event)
                },
            factory = { playerView },
            // Real bug, found live: autoplaying the next episode creates a
            // new active ExoPlayer (either freshly created or promoted from
            // the preload pool), but `factory` only ever runs once for a
            // given AndroidView call site — without this `update`, the
            // on-screen PlayerView stayed bound to the *previous*, already-
            // released player forever. Audio kept working regardless
            // (ExoPlayer's audio output doesn't need a bound view, only video
            // rendering does), which is exactly why sound played over a
            // frozen frame showing the old episode's final progress bar.
            update = { view ->
                view.player = controllerPlayer
                view.useController = !showPauseOverlay
                // Native focus search can reach PlayerView and its children
                // independently of the Compose focus target.
                view.descendantFocusability = if (showPauseOverlay) {
                    ViewGroup.FOCUS_BLOCK_DESCENDANTS
                } else {
                    playerViewDescendantFocusability
                }
                view.isFocusable = !showPauseOverlay && playerViewFocusable
                if (showPauseOverlay) view.hideController()
            },
        )

        if (showContinuePrompt) {
            ContinueOverlay(
                nextTitle = nextTitle,
                nextArtworkUrl = nextArtworkUrl,
                countdownHeld = continueCountdownHeld || soundTaken || soundBorrowed,
                onPlayNow = { showContinuePrompt = false; onContinue() },
                onCancel = {
                    showContinuePrompt = false
                    val creditsSegment = continuePromptCreditsSegment
                    if (creditsSegment != null) {
                        // Popped early, mid-credits — playback never stopped,
                        // so dismiss the offer and keep watching instead of
                        // exiting like the STATE_ENDED-triggered prompt does.
                        dismissedCreditsSegment = creditsSegment
                        continuePromptCreditsSegment = null
                    } else {
                        onBack()
                    }
                },
            )
        }

        if (showPauseOverlay && !showContinuePrompt) {
            val pauseScrub = pendingScrub ?: displayedScrub
            PauseOverlay(
                entry = entry,
                recommendations = recommendations,
                artworkUrl = artworkUrl,
                audioTracks = trackAvailability.audioTracks,
                audioBoostLevel = audioBoostLevel,
                audioBoostStatus = audioBoostStatus,
                onAudioBoostLevel = { level ->
                    audioBoostLevel = level
                    audioBoostStore.set(level)
                },
                subtitleTracks = trackAvailability.subtitleTracks,
                hasNextEpisode = hasNext && entry.entry.kind == MediaKind.EPISODE,
                positionMs = pauseBarDisplayedPositionMs(
                    playerPositionMs = playbackPositionMs,
                    scrubPositionMs = pauseScrub?.positionMs ?: 0L,
                    scrubbing = pauseScrub != null,
                ),
                durationMs = knownDurationMs(),
                onSeekBy = ::seekFromPause,
                onResume = player::play,
                onNextEpisode = onContinue,
                onPlayRecommendation = onPlayRecommendation,
                onSelectAudioTrack = { choice ->
                    initialAudioPreferenceApplied = true
                    if (episodeShowTitle != null && choice.audioLanguageKey != null) {
                        audioLanguagePreferences.set(episodeShowTitle, choice.audioLanguageKey)
                    }
                    selectAudioTrack(player, choice)
                },
                onSelectSubtitleTrack = { choice -> selectSubtitleTrack(player, choice) },
                onReportProblem = onReportProblem,
                onShowSeasons = onShowSeasons,
            )
        }

        if (displayedScrub != null && !showPauseOverlay && !showContinuePrompt) {
            SeekScrubOverlay(
                positionMs = displayedScrub.positionMs,
                durationMs = knownDurationMs(),
                // The frame is only meaningful before the jump commits; after
                // it, the real video is already showing that scene.
                preview = scrubPreview?.takeIf { pendingScrub != null },
                modifier = Modifier.align(Alignment.BottomCenter),
            )
        }

        sectionLabel?.takeIf { !showPauseOverlay && !showContinuePrompt }?.let { label ->
            Text(
                label,
                color = SwarmText,
                fontSize = 13.sp,
                fontWeight = FontWeight.Bold,
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .padding(start = 42.dp, top = 36.dp)
                    .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(4.dp))
                    .padding(horizontal = 10.dp, vertical = 5.dp),
            )
        }

        if (offeredIntro == null) {
            offeredPostCredits?.takeIf { !showPauseOverlay && !showContinuePrompt }?.let { segment ->
                Button(
                    onClick = {
                        dismissedPostCredits = segment
                        offeredPostCredits = null
                        controllerPlayer.seekTo(checkNotNull(segment.endMs))
                    },
                    modifier = Modifier
                        .align(Alignment.BottomEnd)
                        .padding(end = 42.dp, bottom = 54.dp)
                        .focusRequester(skipIntroFocusRequester),
                    colors = swarmActionButtonColors(),
                ) {
                    Text("Skip credits  ⏭", color = Color(0xFF04263A), fontWeight = FontWeight.Bold)
                }
            }
        }

        offeredIntro?.takeIf { !showPauseOverlay && !showContinuePrompt }?.let { segment ->
            Button(
                onClick = {
                    dismissedIntro = segment
                    offeredIntro = null
                    controllerPlayer.seekTo(checkNotNull(segment.endMs))
                },
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .padding(end = 42.dp, bottom = 54.dp)
                    .focusRequester(skipIntroFocusRequester),
                colors = swarmActionButtonColors(),
            ) {
                Text("Skip intro  ⏭", color = Color(0xFF04263A), fontWeight = FontWeight.Bold)
            }
        }
    }
}

/** One selectable option in the pause-screen audio/subtitle pickers.
 * [group]/[trackIndex] identify the real Media3 track to select; [group] is
 * null only for the subtitle list's synthetic "Off" entry. */
internal data class TrackChoice(
    val label: String,
    val group: TrackGroup?,
    val trackIndex: Int,
    val isSelected: Boolean,
    /** Stable, normalized language identity used across a show's episodes. */
    val audioLanguageKey: String? = null,
)

private data class TrackAvailability(
    val audioTracks: List<TrackChoice>,
    val subtitleTracks: List<TrackChoice>,
)

private const val OFF_SUBTITLE_CHOICE_LABEL = "Off"

private fun trackAvailability(tracks: Tracks): TrackAvailability {
    val audioTracks = mutableListOf<TrackChoice>()
    val subtitleTracks = mutableListOf<TrackChoice>()
    var subtitleSelected = false
    for (group in tracks.groups) {
        for (index in 0 until group.length) {
            if (!group.isTrackSupported(index)) continue
            val format = group.getTrackFormat(index)
            val isSelected = group.isTrackSelected(index)
            when (group.type) {
                C.TRACK_TYPE_AUDIO -> audioTracks += TrackChoice(
                    label = audioTrackLabel(format, audioTracks.size),
                    group = group.mediaTrackGroup,
                    trackIndex = index,
                    isSelected = isSelected,
                    audioLanguageKey = audioLanguageKey(format, audioTracks.size),
                )
                C.TRACK_TYPE_TEXT -> {
                    subtitleSelected = subtitleSelected || isSelected
                    subtitleTracks += TrackChoice(
                        label = subtitleTrackLabel(format, subtitleTracks.size),
                        group = group.mediaTrackGroup,
                        trackIndex = index,
                        isSelected = isSelected,
                    )
                }
            }
        }
    }
    val offChoice = TrackChoice(
        label = OFF_SUBTITLE_CHOICE_LABEL,
        group = null,
        trackIndex = C.INDEX_UNSET,
        isSelected = !subtitleSelected,
    )
    return TrackAvailability(
        // Every supported Media3 audio track is a real selectable stream.
        // Never collapse two streams merely because their metadata labels
        // happen to match: older multilingual rips commonly leave both
        // tracks unnamed (or name both "und"), and hiding one here makes it
        // impossible for the viewer to reach it (#278).
        audioTracks = audioTracks.withDistinctAudioLabels(),
        subtitleTracks = listOf(offChoice) + subtitleTracks.distinctByLabel(),
    )
}

/// Falls back to a numbered "Audio N" label, mirroring [subtitleTrackLabel],
/// when the container has neither a language tag nor a track name. Without
/// the index, every untagged track collapsed to the same literal "Default
/// audio" string, and [distinctByLabel] then discarded all but one of them —
/// silently hiding the rest of a multi-track file's audio from the picker
/// (#278: an untagged Spanish+English MKV only ever exposed one track).
internal fun audioTrackLabel(format: Format, index: Int): String =
    audioTrackLabel(format.language, format.label, index)

internal fun audioTrackLabel(language: String?, label: String?, index: Int): String =
    language?.takeIf(::isMeaningfulTrackMetadata)?.let(::languageDisplayName)
        ?: label?.takeIf(::isMeaningfulTrackMetadata)
        ?: "Audio ${index + 1}"

/**
 * Produces the cross-episode identity for an audio choice. Language codes are
 * converted to their display language so equivalent tags such as `en`, `eng`,
 * and `en-US` all match. Meaningful track labels cover files whose language is
 * untagged; the numbered label is the last-resort identity for fully untagged
 * multi-audio files.
 */
internal fun audioLanguageKey(language: String?, label: String?, index: Int): String =
    (
        language?.takeIf(::isMeaningfulTrackMetadata)?.let {
            languageDisplayName(it, Locale.ROOT)
        }
            ?: label?.takeIf(::isMeaningfulTrackMetadata)
            ?: "Audio ${index + 1}"
    ).trim().lowercase(Locale.ROOT)

private fun audioLanguageKey(format: Format, index: Int): String =
    audioLanguageKey(format.language, format.label, index)

private fun isMeaningfulTrackMetadata(value: String): Boolean {
    val normalized = value.trim().lowercase()
    return normalized.isNotBlank()
        && normalized !in setOf("und", "undefined", "undetermined", "unknown")
        // FFmpeg disambiguates multiple unnamed HLS renditions as `und`,
        // `und1`, `und2`, … and Media3 may surface those same renditions as
        // `audio_1`, `audio_2`, … . Those are transport identifiers, not
        // labels a viewer should see; retain the numbered Audio N fallback.
        && !(normalized.startsWith("und") && normalized.drop(3).all(Char::isDigit))
        && !Regex("audio[_ -]?\\d+").matches(normalized)
}

internal fun isEnglishAudioLabel(value: String): Boolean =
    value.trim().lowercase().split(Regex("[^a-z]+"))
        .any { it == "en" || it == "eng" || it == "english" }

/** A saved show preference wins; English remains the default for shows that
 * do not have that language available or have never stored a choice. */
internal fun preferredAudioTrack(
    audioTracks: List<TrackChoice>,
    savedLanguage: String?,
): TrackChoice? = savedLanguage?.let { language ->
    audioTracks.firstOrNull { it.audioLanguageKey == language }
} ?: audioTracks.firstOrNull { isEnglishAudioLabel(it.label) }

private fun subtitleTrackLabel(format: Format, index: Int): String =
    format.label?.takeIf(String::isNotBlank)
        ?: format.language?.takeIf(String::isNotBlank)?.let(::languageDisplayName)
        ?: "Subtitle ${index + 1}"

private fun languageDisplayName(code: String, displayLocale: Locale = Locale.getDefault()): String {
    val normalized = code.trim().replace('_', '-')
    val locale = Locale.forLanguageTag(normalized)
    return locale.getDisplayLanguage(displayLocale)
        .takeIf { it.isNotBlank() && !it.equals(normalized, ignoreCase = true) }
        ?: code.uppercase()
}

internal fun List<TrackChoice>.distinctByLabel(): List<TrackChoice> =
    distinctBy { it.label.trim().lowercase() }

/** Preserve every real audio stream while making repeated display labels
 * distinguishable. Two tracks called "English" are not necessarily duplicate
 * streams (commentary, alternate mix, different codec), so label equality can
 * never be used to discard one. */
internal fun List<TrackChoice>.withDistinctAudioLabels(): List<TrackChoice> {
    val totals = groupingBy { it.label.trim().lowercase() }.eachCount()
    val seen = mutableMapOf<String, Int>()
    return map { choice ->
        val key = choice.label.trim().lowercase()
        if (totals[key] == 1) {
            choice
        } else {
            val number = (seen[key] ?: 0) + 1
            seen[key] = number
            choice.copy(label = "${choice.label} $number")
        }
    }
}

/** Applies [choice] as the sole override for its track type, so picking a
 * new audio track deselects whichever one was previously playing. */
private fun selectAudioTrack(player: Player, choice: TrackChoice) {
    val group = choice.group ?: return
    player.trackSelectionParameters = player.trackSelectionParameters
        .buildUpon()
        .setOverrideForType(TrackSelectionOverride(group, choice.trackIndex))
        .build()
}

/** [TrackChoice.group] is null for the synthetic "Off" entry — disabling the
 * text track type is how Media3 turns subtitles off outright, distinct from
 * merely clearing which track is overridden. */
private fun selectSubtitleTrack(player: Player, choice: TrackChoice) {
    val builder = player.trackSelectionParameters
        .buildUpon()
        .clearOverridesOfType(C.TRACK_TYPE_TEXT)
    val group = choice.group
    if (group == null) {
        builder.setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true)
    } else {
        builder
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, false)
            .setOverrideForType(TrackSelectionOverride(group, choice.trackIndex))
    }
    player.trackSelectionParameters = builder.build()
}

private val PausePickerWidth = 285.dp

@Composable
private fun PauseOverlay(
    entry: MergedEntry,
    recommendations: List<MergedEntry>,
    artworkUrl: (MergedEntry) -> String?,
    audioTracks: List<TrackChoice>,
    subtitleTracks: List<TrackChoice>,
    audioBoostLevel: Int,
    audioBoostStatus: String,
    onAudioBoostLevel: (Int) -> Unit,
    hasNextEpisode: Boolean,
    positionMs: Long,
    durationMs: Long?,
    onSeekBy: (Long, KeyEvent?) -> Unit,
    onResume: () -> Unit,
    onNextEpisode: () -> Unit,
    onPlayRecommendation: (MergedEntry) -> Unit,
    onSelectAudioTrack: (TrackChoice) -> Unit,
    onSelectSubtitleTrack: (TrackChoice) -> Unit,
    onReportProblem: (MergedEntry, ProblemReportCategory) -> Unit,
    onShowSeasons: (() -> Unit)?,
) {
    var showProblemPicker by remember(entry.fingerprint) { mutableStateOf(false) }
    val resumeFocusRequester = remember { FocusRequester() }
    LaunchedEffect(entry.fingerprint) { resumeFocusRequester.requestFocus() }
    val media = entry.entry
    val title = if (media.kind == MediaKind.EPISODE) pauseRecommendationTitle(entry) else media.displayTitle()
    val metadata = listOfNotNull(
        media.year?.toString(),
        media.durationSecs?.takeIf { it.isFinite() && it > 0.0 }?.let(::durationLabel),
        media.rating?.takeIf(String::isNotBlank)?.let { "Rated $it" },
        media.communityRating?.let { score ->
            val votes = media.communityRatingVotes?.takeIf { it > 0 }
                ?.let { String.format(Locale.US, " (%,d votes)", it) }
                .orEmpty()
            String.format(Locale.US, "★ %.1f/10", score) + votes
        },
        media.video?.height?.takeIf { it > 0 }?.let { "${it}p" },
    )

    Box(modifier = Modifier.fillMaxSize()) {
        // Scrim: the paused frame still shows through, but dark enough that
        // the title, controls and pickers read clearly on bright scenes
        // (#537 follow-up — the first pass at 0.28 washed the text out).
        // Darker on the left (title) and along the bottom (controls).
        Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.48f)))
        Box(
            Modifier.fillMaxSize().background(
                Brush.horizontalGradient(
                    listOf(Color.Black.copy(alpha = 0.72f), Color.Black.copy(alpha = 0.34f), Color.Black.copy(alpha = 0.12f)),
                ),
            ),
        )
        Box(
            Modifier.fillMaxSize().background(
                Brush.verticalGradient(
                    0.0f to Color.Transparent,
                    0.36f to Color.Transparent,
                    1.0f to Color.Black.copy(alpha = 0.86f),
                ),
            ),
        )
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 44.dp, vertical = 16.dp)
                // The report picker is modal, so its dimmed pause controls must
                // not be reachable after the last picker option. Only override
                // canFocus while it is open: these properties cascade onto every
                // focus target below, and forcing `true` made the "More like
                // this" row's own container take focus instead of a card
                // (issue #497).
                .focusProperties { if (showProblemPicker) canFocus = false },
        ) {
            Column(modifier = Modifier.fillMaxWidth().weight(1f)) {
                Text(
                    "Paused",
                    color = SwarmAccent,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Bold,
                    modifier = Modifier.testTag(UatTestTags.PAUSE_LABEL),
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    title,
                    color = SwarmText,
                    fontSize = 24.sp,
                    fontWeight = FontWeight.Black,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.testTag(UatTestTags.PAUSE_TITLE),
                )
                episodeNumberLabel(entry)?.let { episodeLabel ->
                    Spacer(Modifier.height(2.dp))
                    Text(
                        episodeLabel,
                        color = SwarmText,
                        fontSize = 14.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                if (metadata.isNotEmpty()) {
                    Spacer(Modifier.height(4.dp))
                    Text(
                        metadata.joinToString("  •  "),
                        color = SwarmMuted,
                        fontSize = 13.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.testTag(UatTestTags.PAUSE_METADATA),
                    )
                }
                if (media.genres.isNotEmpty()) {
                    Spacer(Modifier.height(3.dp))
                    Text(
                        media.genres.take(4).joinToString("  •  "),
                        color = SwarmAccent,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.testTag(UatTestTags.PAUSE_GENRES),
                    )
                }
                if (media.cast.isNotEmpty()) {
                    Spacer(Modifier.height(3.dp))
                    Text(
                        "Cast: ${media.cast.take(5).joinToString { it.name }}",
                        color = SwarmMuted,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.testTag(UatTestTags.PAUSE_CAST),
                    )
                }
                media.overview?.takeIf(String::isNotBlank)?.let { overview ->
                    Spacer(Modifier.height(6.dp))
                    Text(
                        overview,
                        color = SwarmMuted,
                        fontSize = 13.sp,
                        lineHeight = 16.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.testTag(UatTestTags.PAUSE_DESCRIPTION),
                    )
                }
                Spacer(Modifier.weight(1f))
                PausePlaybackBar(
                    positionMs = positionMs,
                    durationMs = durationMs,
                    hasNextEpisode = hasNextEpisode,
                    resumeFocusRequester = resumeFocusRequester,
                    onResume = onResume,
                    onNextEpisode = onNextEpisode,
                    onSeekBy = onSeekBy,
                    resumeTag = UatTestTags.PAUSE_RESUME_BUTTON,
                    // The tag stays inside this if so a movie (no next episode)
                    // still reports a problem — the report button is not nested
                    // under the next-episode branch (#354).
                    nextEpisodeTag = if (hasNextEpisode) {
                        UatTestTags.PAUSE_NEXT_EPISODE_BUTTON
                    } else {
                        ""
                    },
                )
                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.Bottom,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    // Icon-only pickers; each opens a modal list (#537 follow-up).
                    AudioBoostPicker(audioBoostLevel, audioBoostStatus, onAudioBoostLevel)
                    TrackPickerBlock(
                        heading = "Audio language",
                        icon = PausePickerIcon.AudioLanguage,
                        choices = audioTracks,
                        emptyLabel = "None reported",
                        onSelect = onSelectAudioTrack,
                        testTag = UatTestTags.PAUSE_AUDIO_TRACK_PICKER,
                        optionTagPrefix = UatTestTags.PAUSE_AUDIO_OPTION_PREFIX,
                    )
                    TrackPickerBlock(
                        heading = "Subtitles",
                        icon = PausePickerIcon.Subtitles,
                        choices = subtitleTracks,
                        emptyLabel = "None available",
                        onSelect = onSelectSubtitleTrack,
                        testTag = UatTestTags.PAUSE_SUBTITLE_TRACK_PICKER,
                        optionTagPrefix = UatTestTags.PAUSE_SUBTITLE_OPTION_PREFIX,
                    )
                    if (onShowSeasons != null) {
                        // Leaves playback for the show's seasons with the
                        // paused episode focused; same quiet icon style.
                        Button(
                            onClick = onShowSeasons,
                            modifier = Modifier
                                .size(40.dp)
                                .testTag(UatTestTags.PAUSE_SEASONS_BUTTON)
                                .semantics { contentDescription = "Seasons" },
                            contentPadding = PaddingValues(0.dp),
                            colors = swarmQuietButtonColors(),
                            border = swarmQuietButtonBorder(CircleShape),
                            shape = ButtonDefaults.shape(shape = CircleShape),
                        ) {
                            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                                PausePickerGlyph(PausePickerIcon.Seasons)
                            }
                        }
                    }
                    Spacer(Modifier.weight(1f))
                    Button(
                        onClick = { showProblemPicker = true },
                        colors = swarmQuietButtonColors(),
                        border = swarmQuietButtonBorder(RoundedCornerShape(18.dp)),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
                        shape = ButtonDefaults.shape(shape = RoundedCornerShape(18.dp)),
                        modifier = Modifier.testTag(UatTestTags.PAUSE_REPORT_PROBLEM_BUTTON),
                    ) {
                        // material3 Text doesn't read the tv Button's content color
                        // (it falls back to black), so pass it explicitly — the same
                        // color the picker glyphs draw with, including on focus.
                        Text(
                            "Report a problem",
                            color = LocalContentColor.current,
                            fontWeight = FontWeight.SemiBold,
                            fontSize = 13.sp,
                            maxLines = 1,
                        )
                    }
                }
            }

            if (recommendations.isNotEmpty()) {
                Spacer(Modifier.height(12.dp))
                Text("More like this", color = SwarmText, fontSize = 17.sp, fontWeight = FontWeight.Bold)
                Spacer(Modifier.height(8.dp))
                LazyRow(
                    modifier = Modifier.fillMaxWidth().height(186.dp),
                    // Room for the focused card's lift and border so it isn't clipped.
                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 12.dp),
                    // Wide enough that the lifted, bordered card never overlaps
                    // its neighbour, so only one poster reads as selected.
                    horizontalArrangement = Arrangement.spacedBy(32.dp),
                ) {
                    items(recommendations, key = { it.fingerprint }) { recommendation ->
                        PauseRecommendationCard(
                            entry = recommendation,
                            artworkUrl = artworkUrl(recommendation),
                            onClick = { onPlayRecommendation(recommendation) },
                        )
                    }
                }
            }
        }
        if (showProblemPicker) {
            ProblemReportPicker(
                onReport = { category ->
                    onReportProblem(entry, category)
                    showProblemPicker = false
                },
                onDismiss = { showProblemPicker = false },
            )
        }
    }
}

/** Playback row on the pause screen: rewind, timeline, fast-forward, then
 * icon-only next episode (episodes only) and resume. Resume is the control
 * [resumeFocusRequester] lands on when the overlay opens. */
@Composable
private fun PausePlaybackBar(
    positionMs: Long,
    durationMs: Long?,
    hasNextEpisode: Boolean,
    resumeFocusRequester: FocusRequester,
    onResume: () -> Unit,
    onNextEpisode: () -> Unit,
    onSeekBy: (Long, KeyEvent?) -> Unit,
    resumeTag: String,
    nextEpisodeTag: String,
) {
    val fraction = scrubProgressFraction(positionMs, durationMs)
    val elapsed = formatPlaybackClock(positionMs)
    val remaining = durationMs?.takeIf { it > 0L }?.let { duration ->
        "-" + formatPlaybackClock((duration - positionMs.coerceIn(0L, duration)).coerceAtLeast(0L))
    }
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        PauseSeekButton(
            icon = PauseTransportIcon.Rewind,
            contentDescription = "Rewind",
            onSeek = { event -> onSeekBy(-PLAYBACK_SEEK_STEP_MS, event) },
            modifier = Modifier.testTag(UatTestTags.PAUSE_REWIND_BUTTON),
        )
        Text(
            elapsed,
            color = SwarmText,
            fontSize = 13.sp,
            fontWeight = FontWeight.Bold,
            textAlign = TextAlign.Start,
            maxLines = 1,
            modifier = Modifier.width(78.dp),
        )
        PauseTimeline(fraction = fraction, modifier = Modifier.weight(1f))
        if (remaining != null) {
            Text(
                remaining,
                color = SwarmMuted,
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                textAlign = TextAlign.End,
                maxLines = 1,
                modifier = Modifier.width(86.dp),
            )
        }
        PauseSeekButton(
            icon = PauseTransportIcon.FastForward,
            contentDescription = "Fast forward",
            onSeek = { event -> onSeekBy(PLAYBACK_SEEK_STEP_MS, event) },
            modifier = Modifier.testTag(UatTestTags.PAUSE_FAST_FORWARD_BUTTON),
        )
        if (hasNextEpisode) {
            PauseIconButton(
                icon = PauseTransportIcon.Next,
                contentDescription = "Next episode",
                onClick = onNextEpisode,
                modifier = Modifier.testTag(nextEpisodeTag),
            )
        }
        PauseIconButton(
            icon = PauseTransportIcon.Play,
            contentDescription = "Resume",
            onClick = onResume,
            emphasized = true,
            modifier = Modifier.focusRequester(resumeFocusRequester).testTag(resumeTag),
        )
    }
}

@Composable
private fun PauseTimeline(fraction: Float?, modifier: Modifier = Modifier) {
    BoxWithConstraints(
        modifier = modifier.height(14.dp).testTag(UatTestTags.PAUSE_PLAYBACK_BAR),
        contentAlignment = Alignment.CenterStart,
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(4.dp)
                .clip(RoundedCornerShape(2.dp))
                .background(SwarmBorder),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxHeight()
                    .fillMaxWidth(fraction ?: 0f)
                    .background(SwarmAccent),
            )
        }
        if (fraction != null) {
            Box(
                modifier = Modifier
                    .offset(x = (maxWidth * fraction - 6.dp).coerceIn(0.dp, (maxWidth - 12.dp).coerceAtLeast(0.dp)))
                    .size(12.dp)
                    .clip(CircleShape)
                    .background(SwarmText),
            )
        }
    }
}

@Composable
private fun PauseSeekButton(
    icon: PauseTransportIcon,
    contentDescription: String,
    onSeek: (KeyEvent?) -> Unit,
    modifier: Modifier = Modifier,
) {
    PauseIconButton(
        icon = icon,
        contentDescription = contentDescription,
        onClick = { onSeek(null) },
        modifier = modifier.onPreviewKeyEvent { event ->
            val native = event.nativeKeyEvent
            if (native.action != KeyEvent.ACTION_DOWN || native.repeatCount == 0) return@onPreviewKeyEvent false
            if (!isPauseSelectKey(native.keyCode)) return@onPreviewKeyEvent false
            onSeek(native)
            true
        },
    )
}

private enum class PauseTransportIcon { Rewind, Play, FastForward, Next }

@Composable
private fun PauseIconButton(
    icon: PauseTransportIcon,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    emphasized: Boolean = false,
) {
    Button(
        onClick = onClick,
        modifier = modifier
            .size(if (emphasized) 48.dp else 40.dp)
            .semantics { this.contentDescription = contentDescription },
        contentPadding = PaddingValues(0.dp),
        colors = if (emphasized) swarmActionButtonColors() else swarmQuietButtonColors(),
        border = if (emphasized) ButtonDefaults.border() else swarmQuietButtonBorder(CircleShape),
        shape = ButtonDefaults.shape(shape = CircleShape),
    ) {
        // The button's content Row starts at the left edge; a full-size
        // centered box keeps the glyph in the middle of the circle.
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            PauseTransportGlyph(icon)
        }
    }
}

/** Drawn shapes, not font glyphs, so rewind and fast-forward stay visible on
 * Fire TV fonts that do not include those characters. The color follows the
 * button's content color, including the focused and pressed states. That
 * color is tv-material3's `LocalContentColor`, which its `Button` provides;
 * the phone-Material `LocalContentColor` is never set here and reads black,
 * which left these glyphs black on the dark quiet buttons. */
@Composable
private fun PauseTransportGlyph(icon: PauseTransportIcon) {
    val color = LocalContentColor.current
    Canvas(Modifier.size(18.dp)) {
        val width = size.width
        val height = size.height
        fun triangle(pointingLeft: Boolean, start: Float, end: Float) {
            val path = Path().apply {
                if (pointingLeft) {
                    moveTo(end, 0f)
                    lineTo(start, height / 2f)
                    lineTo(end, height)
                } else {
                    moveTo(start, 0f)
                    lineTo(end, height / 2f)
                    lineTo(start, height)
                }
                close()
            }
            drawPath(path, color)
        }
        when (icon) {
            // A right-pointing triangle looks centered when its centroid
            // (one third of the way from its flat side) sits on the middle.
            PauseTransportIcon.Play -> triangle(pointingLeft = false, start = width * 0.27f, end = width * 0.96f)
            PauseTransportIcon.Rewind -> {
                triangle(pointingLeft = true, start = width * 0.06f, end = width * 0.48f)
                triangle(pointingLeft = true, start = width * 0.48f, end = width * 0.90f)
            }
            PauseTransportIcon.FastForward -> {
                triangle(pointingLeft = false, start = width * 0.10f, end = width * 0.52f)
                triangle(pointingLeft = false, start = width * 0.52f, end = width * 0.94f)
            }
            PauseTransportIcon.Next -> {
                triangle(pointingLeft = false, start = width * 0.08f, end = width * 0.62f)
                drawRect(
                    color = color,
                    topLeft = Offset(width * 0.72f, height * 0.08f),
                    size = Size(width * 0.16f, height * 0.84f),
                )
            }
        }
    }
}

private fun isPauseSelectKey(keyCode: Int): Boolean =
    keyCode == KeyEvent.KEYCODE_DPAD_CENTER ||
        keyCode == KeyEvent.KEYCODE_ENTER ||
        keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER

@Composable
private fun AudioBoostPicker(
    level: Int,
    status: String,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    PauseDropdown(
        heading = "Audio Boost",
        icon = PausePickerIcon.AudioBoost,
        options = audioBoostDropdownOptions(AndroidAudioBoostStore.LEVELS, level),
        emptyLabel = "Off",
        onSelect = onSelect,
        testTag = UatTestTags.PAUSE_AUDIO_BOOST_PICKER,
        optionTagPrefix = UatTestTags.PAUSE_AUDIO_BOOST_OPTION_PREFIX,
        modifier = modifier,
        statusNote = status.takeIf { it.startsWith("Unavailable") },
    )
}

@Composable
private fun TrackPickerBlock(
    heading: String,
    icon: PausePickerIcon,
    choices: List<TrackChoice>,
    emptyLabel: String,
    onSelect: (TrackChoice) -> Unit,
    testTag: String? = null,
    optionTagPrefix: String? = null,
    modifier: Modifier = Modifier,
) {
    PauseDropdown(
        heading = heading,
        icon = icon,
        options = choices.map { PauseDropdownOption(it.label, it, it.isSelected) },
        emptyLabel = emptyLabel,
        onSelect = onSelect,
        testTag = testTag,
        optionTagPrefix = optionTagPrefix,
        modifier = modifier,
    )
}

private enum class PausePickerIcon { AudioBoost, AudioLanguage, Subtitles, Seasons }

/**
 * An icon-only pause-screen picker (issue #497, reworked for #537): a round
 * icon button whose accessible name is [heading] and whose state description
 * is the current value. Pressing it opens a modal [Dialog] titled [heading]
 * that lists the options; choosing one, or Back, closes it and returns focus
 * to the icon. [testTag] tags the icon; options are tagged
 * `optionTagPrefix + index` and only exist while the modal is open. With no
 * options the icon is shown disabled and the modal cannot open.
 *
 * Issue #505: a row hands back the option's own [PauseDropdownOption.value]
 * rather than a list index, so a track list that changes while the list is
 * open can never apply a different track than the one the viewer pressed;
 * and every label goes through [pauseDropdownDisplayLabel] because track
 * names are untrusted container metadata.
 */
@Composable
private fun <T> PauseDropdown(
    heading: String,
    icon: PausePickerIcon,
    options: List<PauseDropdownOption<T>>,
    emptyLabel: String,
    onSelect: (T) -> Unit,
    testTag: String? = null,
    optionTagPrefix: String? = null,
    modifier: Modifier = Modifier,
    statusNote: String? = null,
) {
    var expanded by remember { mutableStateOf(false) }
    val buttonFocus = remember { FocusRequester() }
    val selectedFocus = remember { FocusRequester() }
    val selectedIndex = pauseDropdownSelectedIndex(options)
    val currentValue = options.getOrNull(selectedIndex)
        ?.let { pauseDropdownDisplayLabel(it.label, emptyLabel) }
        ?: emptyLabel
    fun dismiss() {
        expanded = false
        buttonFocus.requestFocus()
    }
    // Close the modal if the list empties underneath it (e.g. tracks reload).
    if (options.isEmpty() && expanded) expanded = false

    Button(
        onClick = { if (options.isNotEmpty()) expanded = true },
        enabled = options.isNotEmpty(),
        modifier = modifier
            .size(40.dp)
            .focusRequester(buttonFocus)
            .then(if (testTag != null) Modifier.testTag(testTag) else Modifier)
            .semantics {
                contentDescription = heading
                stateDescription = statusNote ?: currentValue
            },
        contentPadding = PaddingValues(0.dp),
        colors = swarmQuietButtonColors(),
        border = swarmQuietButtonBorder(CircleShape),
        shape = ButtonDefaults.shape(shape = CircleShape),
    ) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            PausePickerGlyph(icon)
        }
    }
    if (expanded) {
        Dialog(
            onDismissRequest = ::dismiss,
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Column(
                modifier = Modifier
                    .width(PausePickerWidth)
                    .heightIn(max = 340.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(SwarmSurface)
                    .border(1.dp, SwarmBorder, RoundedCornerShape(16.dp))
                    .padding(horizontal = 20.dp, vertical = 18.dp),
            ) {
                Text(
                    heading,
                    color = SwarmText,
                    fontSize = 18.sp,
                    fontWeight = FontWeight.Black,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                statusNote?.let { note ->
                    Spacer(Modifier.height(4.dp))
                    Text(note, color = SwarmMuted, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
                Spacer(Modifier.height(12.dp))
                Column(
                    modifier = Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    for ((index, option) in options.withIndex()) {
                        SelectableChip(
                            pauseDropdownRowLabel(option, emptyLabel),
                            isSelected = option.isSelected,
                            onClick = {
                                onSelect(option.value)
                                dismiss()
                            },
                            focusRequester = if (index == selectedIndex) selectedFocus else null,
                            modifier = Modifier.fillMaxWidth()
                                .then(if (optionTagPrefix != null) Modifier.testTag(optionTagPrefix + index) else Modifier),
                        )
                    }
                }
            }
            LaunchedEffect(Unit) { selectedFocus.requestFocus() }
        }
    }
}

/** Drawn picker icons (speaker with waves, speech bubble, captioned screen)
 * so they render the same on every Fire TV font. Color follows the button's
 * content color, including focused and disabled states. */
@Composable
private fun PausePickerGlyph(icon: PausePickerIcon) {
    val color = LocalContentColor.current
    Canvas(Modifier.size(20.dp)) {
        val w = size.width
        val h = size.height
        val stroke = Stroke(width = w * 0.09f, cap = StrokeCap.Round, join = StrokeJoin.Round)
        when (icon) {
            PausePickerIcon.AudioBoost -> {
                val speaker = Path().apply {
                    moveTo(w * 0.06f, h * 0.36f)
                    lineTo(w * 0.24f, h * 0.36f)
                    lineTo(w * 0.48f, h * 0.14f)
                    lineTo(w * 0.48f, h * 0.86f)
                    lineTo(w * 0.24f, h * 0.64f)
                    lineTo(w * 0.06f, h * 0.64f)
                    close()
                }
                drawPath(speaker, color)
                drawArc(
                    color = color, startAngle = -45f, sweepAngle = 90f, useCenter = false,
                    topLeft = Offset(w * 0.40f, h * 0.30f), size = Size(w * 0.30f, h * 0.40f), style = stroke,
                )
                drawArc(
                    color = color, startAngle = -50f, sweepAngle = 100f, useCenter = false,
                    topLeft = Offset(w * 0.38f, h * 0.12f), size = Size(w * 0.56f, h * 0.76f), style = stroke,
                )
            }
            PausePickerIcon.AudioLanguage -> {
                val bubble = Path().apply {
                    addRoundRect(
                        RoundRect(
                            left = w * 0.06f, top = h * 0.10f, right = w * 0.94f, bottom = h * 0.70f,
                            cornerRadius = CornerRadius(w * 0.16f, w * 0.16f),
                        ),
                    )
                }
                drawPath(bubble, color, style = stroke)
                val tail = Path().apply {
                    moveTo(w * 0.26f, h * 0.66f)
                    lineTo(w * 0.24f, h * 0.92f)
                    lineTo(w * 0.48f, h * 0.68f)
                }
                drawPath(tail, color, style = stroke)
                for (x in listOf(0.32f, 0.50f, 0.68f)) {
                    drawCircle(color, radius = w * 0.06f, center = Offset(w * x, h * 0.40f))
                }
            }
            PausePickerIcon.Subtitles -> {
                val frame = Path().apply {
                    addRoundRect(
                        RoundRect(
                            left = w * 0.05f, top = h * 0.16f, right = w * 0.95f, bottom = h * 0.84f,
                            cornerRadius = CornerRadius(w * 0.12f, w * 0.12f),
                        ),
                    )
                }
                drawPath(frame, color, style = stroke)
                drawLine(color, Offset(w * 0.22f, h * 0.48f), Offset(w * 0.46f, h * 0.48f), strokeWidth = stroke.width, cap = StrokeCap.Round)
                drawLine(color, Offset(w * 0.56f, h * 0.48f), Offset(w * 0.78f, h * 0.48f), strokeWidth = stroke.width, cap = StrokeCap.Round)
                drawLine(color, Offset(w * 0.22f, h * 0.66f), Offset(w * 0.62f, h * 0.66f), strokeWidth = stroke.width, cap = StrokeCap.Round)
            }
            PausePickerIcon.Seasons -> {
                // An episode list: three bulleted rows.
                for (y in listOf(0.22f, 0.50f, 0.78f)) {
                    drawCircle(color, radius = w * 0.07f, center = Offset(w * 0.14f, h * y))
                    drawLine(color, Offset(w * 0.34f, h * y), Offset(w * 0.92f, h * y), strokeWidth = stroke.width, cap = StrokeCap.Round)
                }
            }
        }
    }
}

/** Same 2:3 poster box every other shelf in the app uses (see
 * `CatalogScreen`'s `CARD_MEDIA_HEIGHT`/`MovieShelfScreen`'s
 * `aspectRatio(2f / 3f)`) — a square box here used to force [ArtworkImage]'s
 * `ContentScale.Crop` to chop the top/bottom off every portrait poster. No
 * title underneath either: this shelf is "more like this" browsing, not a
 * text-first list, and the poster art alone reads fine at this size like it
 * does everywhere else artwork is shown without a caption. */
@Composable
private fun PauseRecommendationCard(entry: MergedEntry, artworkUrl: String?, onClick: () -> Unit) {
    val interactionSource = remember { MutableInteractionSource() }
    val focused by interactionSource.collectIsFocusedAsState()
    Card(
        onClick = onClick,
        interactionSource = interactionSource,
        colors = CardDefaults.colors(containerColor = SwarmSurface),
        // Issue #497: a 1.06x scale alone was invisible on the dark pause
        // scrim, so the focused poster also gets a thick accent border, a
        // stronger lift, and the unfocused ones are dimmed.
        scale = CardDefaults.scale(scale = 1f, focusedScale = 1.12f, pressedScale = 1.02f),
        border = CardDefaults.border(
            border = Border(BorderStroke(1.dp, SwarmBorder.copy(alpha = 0.6f)), shape = RoundedCornerShape(6.dp)),
            focusedBorder = Border(BorderStroke(3.dp, SwarmAccent), shape = RoundedCornerShape(6.dp)),
            pressedBorder = Border(BorderStroke(3.dp, SwarmAccentHot), shape = RoundedCornerShape(6.dp)),
        ),
        glow = CardDefaults.glow(focusedGlow = Glow(elevationColor = SwarmAccent, elevation = 12.dp)),
        shape = CardDefaults.shape(RoundedCornerShape(6.dp)),
        modifier = Modifier.width(108.dp).focusProperties {
            down = FocusRequester.Cancel
        },
    ) {
        ArtworkImage(
            label = pauseRecommendationTitle(entry),
            placeholderType = if (entry.entry.kind == MediaKind.MOVIE) "Movie" else "Show",
            primaryUrl = artworkUrl,
            modifier = Modifier.fillMaxWidth().aspectRatio(2f / 3f)
                .graphicsLayer { alpha = if (focused) 1f else 0.72f }
                .clip(RoundedCornerShape(4.dp)),
        )
    }
}

private fun durationLabel(durationSecs: Double): String {
    val totalMinutes = (durationSecs / 60.0).toInt().coerceAtLeast(1)
    val hours = totalMinutes / 60
    val minutes = totalMinutes % 60
    return if (hours == 0) "${minutes}m" else "${hours}h ${minutes}m"
}

/** Only a missing negotiated stream is self-healable. A 404 reported under
 * another Media3 category, or a different bad HTTP status, needs the normal
 * error path instead of an automatic replay loop. */
internal fun shouldRecoverExpiredPlaybackSession(errorCode: Int, responseCode: Int?): Boolean =
    errorCode == PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS && responseCode == 404

/**
 * Gives Media3's stock TV controller an absolute, full-length timeline even
 * when the underlying HLS EVENT playlist currently contains only the first
 * few generated segments.
 */
@androidx.annotation.OptIn(UnstableApi::class)
private class FullDurationPlayer(
    delegate: Player,
    private val catalogDurationMs: Long?,
    private val positionOffsetMs: Long,
    private val restartOutsideAvailableWindow: Boolean,
    /** (target position ms, start the new stream paused). */
    private val onRestartAt: (Long, Boolean) -> Unit,
) : ForwardingPlayer(delegate) {
    private var restartRequested = false

    /** The media's real runtime, or null when it is unknown. An HLS EVENT
     * session without a catalog runtime is unknown: Media3's own duration
     * there is only the window ffmpeg has generated so far (#536). */
    private val fullDurationMs: Long?
        get() = trustedRuntimeMs(
            catalogDurationMs = catalogDurationMs,
            nativeDurationMs = super.getDuration(),
            nativeIsGrowingHlsWindow = restartOutsideAvailableWindow,
        )

    /** Never the partial HLS window. Anything that sanity-checks untrusted
     * markers against the runtime (credits Up next, movie Skip credits)
     * reads this and must see "unknown" rather than the transcode's edge. */
    override fun getDuration(): Long = fullDurationMs ?: C.TIME_UNSET

    /** Bound for rewind/fast-forward and the scrub bar. Unlike [getDuration]
     * this keeps the generated window when the runtime is unknown, so held
     * fast-forward still stops at the transcode's edge. */
    fun scrubDurationMs(): Long = catalogDurationMs ?: super.getDuration()

    override fun getContentDuration(): Long = duration

    override fun getCurrentPosition(): Long = absolutePosition(super.getCurrentPosition())

    override fun getContentPosition(): Long = absolutePosition(super.getContentPosition())

    override fun getBufferedPosition(): Long = absolutePosition(super.getBufferedPosition())

    override fun getContentBufferedPosition(): Long = absolutePosition(super.getContentBufferedPosition())

    override fun getBufferedPercentage(): Int {
        val duration = catalogDurationMs ?: return super.getBufferedPercentage()
        if (duration <= 0) return 0
        return ((bufferedPosition * 100L) / duration).coerceIn(0L, 100L).toInt()
    }

    override fun getCurrentTimeline(): Timeline {
        val timeline = super.getCurrentTimeline()
        val duration = catalogDurationMs ?: return timeline
        return if (timeline.isEmpty) timeline else FullDurationTimeline(timeline, duration)
    }

    override fun isCurrentMediaItemSeekable(): Boolean = catalogDurationMs != null || super.isCurrentMediaItemSeekable

    override fun isCurrentMediaItemDynamic(): Boolean = false

    override fun isCurrentMediaItemLive(): Boolean = false

    override fun seekTo(positionMs: Long) {
        seekTo(currentMediaItemIndex, positionMs)
    }

    override fun seekTo(mediaItemIndex: Int, positionMs: Long) {
        val target = clampToFullDuration(positionMs)
        val availableDuration = super.getDuration()
        val relativeTarget = target - positionOffsetMs
        val outsideAvailableWindow = shouldRestartHlsPlaybackForSeek(relativeTarget, availableDuration)

        // The generated window already runs to the end of the movie, so a seek
        // that lands at/after its edge (fast-forward or Skip credits clamps to
        // the probed duration, which can sit a segment past the transcoded
        // length) needs no new transcode. Restarting here tore down a healthy
        // session — the freeze plus "server has gone offline / reconnected"
        // toasts when fast-forwarding toward post-credit scenes (#484).
        if (restartOutsideAvailableWindow) {
            val localTail = localHlsTailSeekMs(
                relativeTarget,
                availableDuration,
                positionOffsetMs,
                catalogDurationMs,
            )
            if (localTail != null) {
                super.seekTo(mediaItemIndex, localTail)
                return
            }
        }

        if (restartOutsideAvailableWindow && outsideAvailableWindow) {
            if (!restartRequested) {
                restartRequested = true
                // Read before pause(): a seek from the pause screen must
                // reopen paused, or rewind/fast-forward past the transcoded
                // window would resume playback. Only Resume plays.
                val wasPaused = !playWhenReady
                pause()
                onRestartAt(target, wasPaused)
            }
            return
        }
        super.seekTo(mediaItemIndex, relativeTarget.coerceAtLeast(0L))
    }

    override fun seekForward() {
        seekTo(currentPosition + seekForwardIncrement)
    }

    override fun seekBack() {
        seekTo(currentPosition - seekBackIncrement)
    }

    override fun seekToDefaultPosition() {
        seekTo(0L)
    }

    override fun seekToDefaultPosition(mediaItemIndex: Int) {
        seekTo(mediaItemIndex, 0L)
    }

    private fun absolutePosition(relativeMs: Long): Long =
        if (relativeMs == C.TIME_UNSET) relativeMs else positionOffsetMs + relativeMs

    private fun clampToFullDuration(positionMs: Long): Long =
        catalogDurationMs?.let { positionMs.coerceIn(0L, it) } ?: positionMs.coerceAtLeast(0L)
}

internal fun shouldRestartHlsPlaybackForSeek(relativeTargetMs: Long, availableDurationMs: Long): Boolean =
    relativeTargetMs < 0L || availableDurationMs == C.TIME_UNSET || relativeTargetMs > availableDurationMs

/** How close the generated HLS window's end may be to the media's full
 * duration and still count as having reached it. Segment length is 2, 4, or
 * 6 seconds; the probed duration and the summed segment lengths of a finished
 * (or still-closing) transcode differ by up to one segment, plus a little
 * timestamp rounding. Three seconds is shorter than the default 4-second
 * segment, so a seek onto the post-credit tail still restarted the session. */
internal const val HLS_WINDOW_END_TOLERANCE_MS = 7_000L

/** True when a session that began at [positionOffsetMs] and currently exposes
 * [availableDurationMs] of media already covers the movie through its end, so
 * seeks into the tail can be served locally instead of by a new session. */
internal fun hlsWindowReachesMediaEnd(
    positionOffsetMs: Long,
    availableDurationMs: Long,
    fullDurationMs: Long?,
): Boolean =
    fullDurationMs != null &&
        availableDurationMs != C.TIME_UNSET &&
        availableDurationMs > 0L &&
        positionOffsetMs + availableDurationMs >= fullDurationMs - HLS_WINDOW_END_TOLERANCE_MS

/** In-window position for a seek that would otherwise restart HLS, or null
 * when a new session is still required. The returned position is clamped to
 * the generated window so Media3 does not treat the probe-vs-playlist gap as
 * a seek past the end of the media. */
internal fun localHlsTailSeekMs(
    relativeTargetMs: Long,
    availableDurationMs: Long,
    positionOffsetMs: Long,
    fullDurationMs: Long?,
): Long? {
    if (relativeTargetMs <= 0L) return null
    if (!shouldRestartHlsPlaybackForSeek(relativeTargetMs, availableDurationMs)) return null
    if (!hlsWindowReachesMediaEnd(positionOffsetMs, availableDurationMs, fullDurationMs)) return null
    return relativeTargetMs.coerceAtMost(availableDurationMs)
}

/** Single-item timeline facade used by [FullDurationPlayer]. */
private class FullDurationTimeline(
    private val delegate: Timeline,
    fullDurationMs: Long,
) : Timeline() {
    private val fullDurationUs = fullDurationMs * 1000L

    override fun getWindowCount(): Int = delegate.windowCount

    override fun getWindow(windowIndex: Int, window: Window, defaultPositionProjectionUs: Long): Window =
        delegate.getWindow(windowIndex, window, defaultPositionProjectionUs).apply {
            durationUs = fullDurationUs
            defaultPositionUs = 0L
            positionInFirstPeriodUs = 0L
            isSeekable = true
            isDynamic = false
            liveConfiguration = null
        }

    override fun getPeriodCount(): Int = delegate.periodCount

    override fun getPeriod(periodIndex: Int, period: Period, setIds: Boolean): Period =
        delegate.getPeriod(periodIndex, period, setIds).apply {
            durationUs = fullDurationUs
            positionInWindowUs = 0L
        }

    override fun getIndexOfPeriod(uid: Any): Int = delegate.getIndexOfPeriod(uid)

    override fun getUidOfPeriod(periodIndex: Int): Any = delegate.getUidOfPeriod(periodIndex)
}

/** Media3 owns the movie/show transport UI, so tint its native buttons with
 * the same white -> cyan -> hot interaction sequence as Compose actions. */
private fun applySwarmPlaybackControlColors(root: ViewGroup) {
    val states = arrayOf(
        intArrayOf(android.R.attr.state_pressed),
        intArrayOf(android.R.attr.state_focused),
        intArrayOf(),
    )
    val colors = intArrayOf(SwarmAccentHot.toArgb(), SwarmAccent.toArgb(), Color.White.toArgb())
    for (index in 0 until root.childCount) {
        when (val child = root.getChildAt(index)) {
            is ImageButton -> child.imageTintList = ColorStateList(states, colors)
            is ViewGroup -> applySwarmPlaybackControlColors(child)
        }
    }
}

@Composable
private fun ContinueOverlay(
    nextTitle: String?,
    nextArtworkUrl: String?,
    countdownHeld: Boolean,
    onPlayNow: () -> Unit,
    onCancel: () -> Unit,
) {
    var secondsLeft by remember { mutableStateOf(CONTINUE_COUNTDOWN_SECS) }
    LaunchedEffect(countdownHeld) {
        if (countdownHeld) return@LaunchedEffect
        while (secondsLeft > 0) {
            delay(1000)
            secondsLeft -= 1
        }
        onPlayNow()
    }
    val playNowFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { playNowFocusRequester.requestFocus() }

    Box(
        modifier = Modifier.fillMaxSize()
            .background(Color.Black.copy(alpha = 0.78f))
            .testTag(UatTestTags.CONTINUE_OVERLAY),
        contentAlignment = Alignment.BottomEnd,
    ) {
        Column(modifier = Modifier.padding(40.dp).width(340.dp)) {
            Text("Up next", color = SwarmMuted, fontSize = 13.sp)
            Spacer(Modifier.height(4.dp))
            Text(nextTitle ?: "Next episode", color = SwarmText, fontSize = 18.sp, fontWeight = FontWeight.Bold)
            Spacer(Modifier.height(12.dp))
            ArtworkImage(
                label = nextTitle ?: "Next episode",
                placeholderType = "Show",
                primaryUrl = nextArtworkUrl,
                modifier = Modifier.width(140.dp).aspectRatio(16f / 9f).clip(RoundedCornerShape(4.dp)),
            )
            Spacer(Modifier.height(16.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Button(
                    onClick = onPlayNow,
                    modifier = Modifier.focusRequester(playNowFocusRequester)
                        .testTag(UatTestTags.CONTINUE_PLAY_NOW_BUTTON),
                    colors = swarmActionButtonColors(),
                ) {
                    Text(
                        if (countdownHeld) "Play now" else "Play now ($secondsLeft)",
                        color = Color(0xFF04263A),
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Bold,
                    )
                }
                Button(
                    onClick = onCancel,
                    colors = swarmActionButtonColors(),
                    modifier = Modifier.testTag(UatTestTags.CONTINUE_CANCEL_BUTTON),
                ) {
                    Text("Cancel", fontSize = 14.sp)
                }
            }
        }
    }
}
