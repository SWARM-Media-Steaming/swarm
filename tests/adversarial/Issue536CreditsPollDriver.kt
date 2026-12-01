// Driver for the issue #536 Fire TV poll-loop suites. The wrapper script
// (test_issue_536_fire_tv_credits_poll.py) extracts, verbatim from
// PlayerScreen.kt, the body of the position poll loop that decides the
// Up next prompt and the "Credits"/"Recap" label, plus every top-level
// helper and constant that body uses, and compiles them next to this file
// as `Issue536PollState.pollOnce()`. These stand-ins replace only the
// Media3/Compose/core types that body touches.

import kotlin.system.exitProcess

enum class SkipSegmentKind { INTRO, RECAP, CREDITS, PREVIEW }

data class SkipSegment(val kind: SkipSegmentKind, val startMs: Long? = null, val endMs: Long? = null)

enum class MediaKind { MOVIE, EPISODE, TRACK }

class FakeMedia(val kind: MediaKind, val skipSegments: List<SkipSegment>)

class FakeEntry(val entry: FakeMedia, val fingerprint: String = "fp")

class FakePlayer(var currentPosition: Long, var duration: Long)

object C {
    const val TIME_UNSET: Long = Long.MIN_VALUE + 1
}

private val failures = mutableListOf<String>()

private fun expect(name: String, expected: Any?, actual: Any?) {
    if (expected != actual) failures += "$name: expected $expected but got $actual"
}

private fun state(kind: MediaKind, segments: List<SkipSegment>, durationMs: Long, hasNext: Boolean) =
    Issue536PollState(FakeEntry(FakeMedia(kind, segments)), FakePlayer(0L, durationMs), hasNext)

private fun Issue536PollState.at(positionMs: Long): Issue536PollState {
    controllerPlayer.currentPosition = positionMs
    pollOnce()
    return this
}

// "On Fire TV and Roku, Loki S1E1 offers Up next at ~48:22, not at end of file."
// "For the Up next trigger (episodes, `hasNext`), treat a CREDITS segment with
// `endMs == null` as ending at the media duration."
// "An episode with a bogus credits marker (start after end / far before end)
// does not pop Up next early."
// "Show the \"Credits\" section label for open-ended credits too."
private fun upNextScenarios() {
    val lokiCredits = SkipSegment(SkipSegmentKind.CREDITS, startMs = 2_902_042L, endMs = null)
    val loki = state(MediaKind.EPISODE, listOf(lokiCredits), 3_120_000L, hasNext = true)
    for (position in listOf(60_000L, 1_560_000L, 2_520_000L, 2_902_041L)) {
        loki.at(position)
        expect("Loki: no Up next at $position ms", false, loki.showContinuePrompt)
    }
    loki.at(2_902_042L)
    expect("Loki: Up next at 48:22", true, loki.showContinuePrompt)
    expect("Loki: prompt is tied to the credits marker (Cancel/Back keeps watching)", lokiCredits, loki.continuePromptCreditsSegment)
    expect("Loki: next episode preloaded", 1, loki.preloads)

    // Viewer cancelled the credits prompt: it stays dismissed and the
    // section label now reads "Credits" for the open-ended marker.
    loki.showContinuePrompt = false
    loki.dismissedCreditsSegment = lokiCredits
    loki.continuePromptCreditsSegment = null
    loki.at(2_950_000L)
    expect("Loki: dismissed prompt does not pop again", false, loki.showContinuePrompt)
    expect("Loki: open-ended credits show the Credits label", "Credits", loki.sectionLabel)

    val hour = 3_600_000L
    val bogus = listOf(
        "40 minutes before the end" to SkipSegment(SkipSegmentKind.CREDITS, startMs = 1_200_000L, endMs = null),
        "after the end of the file" to SkipSegment(SkipSegmentKind.CREDITS, startMs = hour + 30_000L, endMs = null),
    )
    for ((label, segment) in bogus) {
        val episode = state(MediaKind.EPISODE, listOf(segment), hour, hasNext = true)
        for (position in listOf(1_200_000L, 1_800_000L, 3_000_000L, hour - 1L)) {
            episode.at(position)
            expect("bogus credits $label: no Up next at $position ms", false, episode.showContinuePrompt)
            expect("bogus credits $label: no Credits label at $position ms", null, episode.sectionLabel)
        }
    }

    // A movie never pops Up next, even inside trusted credits.
    val movie = state(MediaKind.MOVIE, listOf(lokiCredits), 3_120_000L, hasNext = true)
    movie.at(2_950_000L)
    expect("movie: no Up next", false, movie.showContinuePrompt)
}

// "Show the \"Credits\" section label for open-ended credits too." -- i.e.
// in addition to the closed (real endMs) credits markers that already got
// the label. A movie's closed credits marker that ends before a
// post-credits scene is trusted enough for the "Skip credits" offer
// (#483), so the same marker must still be labelled "Credits".
private fun labelScenarios() {
    val duration = 7_800_000L // 2:10:00
    val credits = SkipSegment(SkipSegmentKind.CREDITS, startMs = 6_960_000L, endMs = 7_680_000L) // 1:56:00-2:08:00
    val movie = state(MediaKind.MOVIE, listOf(credits), duration, hasNext = false)
    movie.at(7_000_000L)
    expect("movie closed credits: Skip credits is offered", credits, movie.offeredPostCredits)
    expect("movie closed credits: Credits label", "Credits", movie.sectionLabel)

    // Control: a closed credits marker inside the last ten minutes.
    val late = SkipSegment(SkipSegmentKind.CREDITS, startMs = 7_300_000L, endMs = 7_680_000L)
    val lateMovie = state(MediaKind.MOVIE, listOf(late), duration, hasNext = false)
    lateMovie.at(7_400_000L)
    expect("movie late closed credits: Credits label", "Credits", lateMovie.sectionLabel)
}

fun main(args: Array<String>) {
    when (args.firstOrNull()) {
        "up-next" -> upNextScenarios()
        "label" -> labelScenarios()
        else -> {
            println("usage: up-next | label")
            exitProcess(2)
        }
    }
    if (failures.isNotEmpty()) {
        failures.forEach { println("FAIL: $it") }
        exitProcess(1)
    }
    println("ALL_OK")
}
