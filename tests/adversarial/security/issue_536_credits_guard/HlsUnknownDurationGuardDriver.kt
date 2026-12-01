// Driver for test_hls_unknown_duration_guard.py (issue #536 security
// regression). The wrapper compiles, verbatim from PlayerScreen.kt, the
// position poll loop body, its helpers, and FullDurationPlayer.getDuration()
// next to this file. These stand-ins replace only Media3/core types.
//
// Threat: TheIntroDB is community-contributed, so a credits marker is
// untrusted input. The issue's guard must keep a bogus marker from popping
// Up next (with its autoplay countdown) mid-episode:
//   "Sanity-guard so bad community data can't pop the prompt mid-episode:
//    accept the marker only if `startMs < duration` and it starts within the
//    last ~10 minutes (and past ~50% of runtime)."
//   "An episode with a bogus credits marker (start after end / far before
//    end) does not pop Up next early."

import kotlin.system.exitProcess

enum class SkipSegmentKind { INTRO, RECAP, CREDITS, PREVIEW }

data class SkipSegment(val kind: SkipSegmentKind, val startMs: Long? = null, val endMs: Long? = null)

enum class MediaKind { MOVIE, EPISODE, TRACK }

class FakeMedia(
    val kind: MediaKind,
    val skipSegments: List<SkipSegment>,
    val durationSecs: Double?,
)

class FakeEntry(val entry: FakeMedia, val fingerprint: String = "fp")

object C {
    const val TIME_UNSET: Long = Long.MIN_VALUE + 1
}

/** Stand-in for Media3's ForwardingPlayer over an HLS EVENT playlist: its
 * own duration is the window ffmpeg has generated so far. */
open class StubForwardingPlayer(var windowMs: Long) {
    open fun getDuration(): Long = windowMs
}

private val failures = mutableListOf<String>()

private fun expect(name: String, expected: Any?, actual: Any?) {
    if (expected != actual) failures += "$name: expected $expected but got $actual"
}

private const val HOUR_MS = 3_600_000L

private fun episode(segments: List<SkipSegment>, catalogDurationMs: Long?): GuardPollState {
    val secs = catalogDurationMs?.let { it / 1000.0 }
    return GuardPollState(
        entry = FakeEntry(FakeMedia(MediaKind.EPISODE, segments, secs)),
        controllerPlayer = GuardControllerPlayer(
            fullDurationMs = catalogDurationMs,
            positionOffsetMs = 0L,
            windowMs = C.TIME_UNSET,
            currentPosition = 0L,
        ),
        hasNext = true,
        mediaDurationSecs = secs,
        positionOffsetSecs = 0.0,
    )
}

/** Plays from 0 to [untilMs], polling every second like the 250 ms loop
 * would, with the HLS window at [window] for each playhead position. */
private fun GuardPollState.play(untilMs: Long, window: (Long) -> Long): Long? {
    var position = 0L
    while (position <= untilMs) {
        controllerPlayer.currentPosition = position
        controllerPlayer.windowMs = window(position).coerceAtMost(HOUR_MS)
        pollOnce()
        if (showContinuePrompt) return position
        position += 1_000L
    }
    return null
}

private fun scenarios() {
    // Control: the harness does see a real credits prompt when the catalog
    // knows the runtime (Loki-style open-ended marker 8 minutes from the end).
    val legit = SkipSegment(SkipSegmentKind.CREDITS, startMs = HOUR_MS - 480_000L, endMs = null)
    val known = episode(listOf(legit), HOUR_MS)
    expect("control: legit credits pop Up next at 52:00", HOUR_MS - 480_000L, known.play(HOUR_MS - 1_000L) { it * 2 })

    // Control: with a known runtime the same bogus marker is ignored.
    val bogusEarly = SkipSegment(SkipSegmentKind.CREDITS, startMs = 300_000L, endMs = null)
    val guarded = episode(listOf(bogusEarly), HOUR_MS)
    expect("control: bogus 5:00 marker ignored when runtime is known", null, guarded.play(HOUR_MS - 1_000L) { it * 2 })

    // Bypass 1: catalog has no duration, HLS transcode runs at 2x realtime.
    // A bogus open-ended marker 55 minutes before the end must not pop.
    val unknownFast = episode(listOf(bogusEarly), null)
    val poppedFast = unknownFast.play(HOUR_MS - 1_000L) { it * 2 }
    expect("no catalog duration, HLS at 2x: bogus 5:00 credits marker pops Up next at", null, poppedFast)

    // Bypass 2: catalog has no duration, transcode paced near realtime
    // (window = playhead + 30 s of buffer). A marker 40 minutes before the
    // end -- the House / X-Files / Lost case the issue quotes -- must not pop.
    val bogusForty = SkipSegment(SkipSegmentKind.CREDITS, startMs = 20L * 60_000L, endMs = null)
    val unknownPaced = episode(listOf(bogusForty), null)
    val poppedPaced = unknownPaced.play(HOUR_MS - 1_000L) { it + 30_000L }
    expect("no catalog duration, HLS near realtime: bogus 20:00 credits marker pops Up next at", null, poppedPaced)
    expect("no catalog duration: Credits label for a bogus 20:00 marker", null, unknownPaced.sectionLabel)
}

fun main() {
    scenarios()
    if (failures.isEmpty()) {
        println("ALL_OK")
    } else {
        failures.forEach { println("FAIL: $it") }
        exitProcess(1)
    }
}
