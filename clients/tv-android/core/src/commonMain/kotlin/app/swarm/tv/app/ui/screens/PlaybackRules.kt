/**
 * Playback rules every SWARM client shares: skip intro and credits, Up Next,
 * the media's trusted runtime, and seeking inside a growing HLS window.
 * They hold no player types, so each platform feeds in plain positions.
 */
package app.swarm.tv.app.ui.screens

import app.swarm.tv.core.peer.SkipSegment
import app.swarm.tv.core.peer.SkipSegmentKind

/** "Not known yet", with the same value Media3 uses for `C.TIME_UNSET`. */
const val TIME_UNSET_MS = Long.MIN_VALUE + 1

const val CONTINUE_COUNTDOWN_SECS = 8

const val SKIP_INTRO_OFFER_MS = 10_000L

const val INTRO_POSITION_POLL_MS = 250L

const val PERIODIC_POSITION_SAVE_MS = 15_000L

/** Rewind/fast-forward step for D-pad left/right, the remote's dedicated
 * transport keys, and the native controller's buttons — 15 seconds, like
 * mainstream streaming apps (#498). Android's own key-repeat mechanism
 * redelivers ACTION_DOWN with an incrementing repeatCount while a hardware
 * button stays held, so applying those repeats (paced by
 * [SCRUB_REPEAT_INTERVAL_MS]) is what makes holding the button keep
 * scrubbing in 15-second increments. */
const val PLAYBACK_SEEK_STEP_MS = 15_000L

/** Returns the [kind] IntroDB marker covering [positionMs], using IntroDB's
 * null-start convention for a segment that begins with the episode.
 * Open-ended segments (no [SkipSegment.endMs]) cannot provide a skip target
 * or a reliable "still in this section" bound, so they're ignored — same
 * reasoning [activeIntroSegment] always applied, generalized to any kind. */
fun activeSkipSegment(segments: List<SkipSegment>, positionMs: Long, kind: SkipSegmentKind): SkipSegment? =
    segments.firstOrNull { segment ->
        if (segment.kind != kind) return@firstOrNull false
        val start = segment.startMs ?: 0L
        val end = segment.endMs ?: return@firstOrNull false
        start >= 0L && end > start && positionMs >= start && positionMs < end
    }

fun activeIntroSegment(segments: List<SkipSegment>, positionMs: Long): SkipSegment? =
    activeSkipSegment(segments, positionMs, SkipSegmentKind.INTRO)

/** How close to the end a credits start must fall before it may pop Up next.
 * Keep in sync with `swarm_media::credits::CREDITS_TAIL_WINDOW_MS`. */
const val CREDITS_UP_NEXT_TAIL_MS = 10 * 60 * 1000L

/** Earliest media time at which a credits start is trusted. `null` when the
 * duration is unknown — Up next then waits for the real end of the file. */
fun creditsWindowStartMs(durationMs: Long): Long? {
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
fun creditsUpNextSegment(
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
fun trustedRuntimeMs(
    catalogDurationMs: Long?,
    nativeDurationMs: Long,
    nativeIsGrowingHlsWindow: Boolean,
): Long? {
    if (catalogDurationMs != null && catalogDurationMs > 0L) return catalogDurationMs
    if (nativeIsGrowingHlsWindow) return null
    return nativeDurationMs.takeIf { it != TIME_UNSET_MS && it > 0L }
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
fun nextIntroOffer(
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
const val POST_CREDITS_MIN_REMAINING_MS = 5_000L

/**
 * Next value for the movie-only "Skip credits" offer: while the playhead is in
 * a CREDITS marker with a known end, offer a jump to that end, where a
 * post-credits scene would begin. Returns null for episodes (they use the
 * next-episode prompt instead) and when the marker ends at/after the end of
 * the media ([durationMs] known), since there is no post-credits scene to
 * reach. Returns [current] while the active marker is the dismissed one.
 */
fun nextPostCreditsOffer(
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

fun shouldRestartHlsPlaybackForSeek(relativeTargetMs: Long, availableDurationMs: Long): Boolean =
    relativeTargetMs < 0L || availableDurationMs == TIME_UNSET_MS || relativeTargetMs > availableDurationMs

/** How close the generated HLS window's end may be to the media's full
 * duration and still count as having reached it. Segment length is 2, 4, or
 * 6 seconds; the probed duration and the summed segment lengths of a finished
 * (or still-closing) transcode differ by up to one segment, plus a little
 * timestamp rounding. Three seconds is shorter than the default 4-second
 * segment, so a seek onto the post-credit tail still restarted the session. */
const val HLS_WINDOW_END_TOLERANCE_MS = 7_000L

/** True when a session that began at [positionOffsetMs] and currently exposes
 * [availableDurationMs] of media already covers the movie through its end, so
 * seeks into the tail can be served locally instead of by a new session. */
fun hlsWindowReachesMediaEnd(
    positionOffsetMs: Long,
    availableDurationMs: Long,
    fullDurationMs: Long?,
): Boolean =
    fullDurationMs != null &&
        availableDurationMs != TIME_UNSET_MS &&
        availableDurationMs > 0L &&
        positionOffsetMs + availableDurationMs >= fullDurationMs - HLS_WINDOW_END_TOLERANCE_MS

/** In-window position for a seek that would otherwise restart HLS, or null
 * when a new session is still required. The returned position is clamped to
 * the generated window so Media3 does not treat the probe-vs-playlist gap as
 * a seek past the end of the media. */
fun localHlsTailSeekMs(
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
