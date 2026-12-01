package app.swarm.tv.app.ui.screens

import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.PlaybackException
import app.swarm.tv.core.peer.SkipSegment
import app.swarm.tv.core.peer.SkipSegmentKind
import java.io.EOFException
import java.io.IOException
import java.net.SocketException
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PlayerSeekTest {
    @Test
    fun `intro marker is active only inside its seekable bounds`() {
        val intro = SkipSegment(SkipSegmentKind.INTRO, startMs = 30_000L, endMs = 90_000L)

        assertEquals(null, activeIntroSegment(listOf(intro), 29_999L))
        assertEquals(intro, activeIntroSegment(listOf(intro), 30_000L))
        assertEquals(intro, activeIntroSegment(listOf(intro), 89_999L))
        assertEquals(null, activeIntroSegment(listOf(intro), 90_000L))
    }

    @Test
    fun `post credits offer is movie only and targets the credits end`() {
        val credits = SkipSegment(SkipSegmentKind.CREDITS, startMs = 6_000_000L, endMs = 6_300_000L)
        val duration = 6_600_000L

        assertEquals(credits, nextPostCreditsOffer(listOf(credits), 6_100_000L, duration, true, null, null))
        assertEquals(null, nextPostCreditsOffer(listOf(credits), 6_100_000L, duration, false, null, null))
        assertEquals(null, nextPostCreditsOffer(listOf(credits), 5_000_000L, duration, true, null, null))
        assertEquals(null, nextPostCreditsOffer(listOf(credits), 6_100_000L, duration, true, null, credits))
    }

    @Test
    fun `post credits offer is skipped when credits run to the end`() {
        val toEnd = SkipSegment(SkipSegmentKind.CREDITS, startMs = 6_000_000L, endMs = 6_598_000L)
        val openEnded = SkipSegment(SkipSegmentKind.CREDITS, startMs = 6_000_000L, endMs = null)

        assertEquals(null, nextPostCreditsOffer(listOf(toEnd), 6_100_000L, 6_600_000L, true, null, null))
        assertEquals(null, nextPostCreditsOffer(listOf(openEnded), 6_100_000L, 6_600_000L, true, null, null))
        assertEquals(toEnd, nextPostCreditsOffer(listOf(toEnd), 6_100_000L, 0L, true, null, null))
    }

    @Test
    fun `open-ended credits pop up next only inside the ending window`() {
        // Loki S1E1: credits at 48:22 of a 52:00 episode, open-ended.
        val loki = SkipSegment(SkipSegmentKind.CREDITS, startMs = 2_902_042L, endMs = null)
        val duration = 3_120_000L
        assertEquals(loki, creditsUpNextSegment(listOf(loki), 2_902_042L, duration))
        assertEquals(null, creditsUpNextSegment(listOf(loki), 2_902_041L, duration))
        assertEquals(null, creditsUpNextSegment(listOf(loki), duration, duration))

        val hour = 3_600_000L
        val early = SkipSegment(SkipSegmentKind.CREDITS, startMs = 1_200_000L, endMs = null)
        val afterEnd = SkipSegment(SkipSegmentKind.CREDITS, startMs = hour + 1_000L, endMs = null)
        assertEquals(null, creditsUpNextSegment(listOf(early), 1_200_000L, hour))
        assertEquals(null, creditsUpNextSegment(listOf(afterEnd), hour - 1_000L, hour))
        assertEquals(null, creditsUpNextSegment(listOf(loki), 2_902_042L, 0L))
        assertEquals(null, creditsUpNextSegment(listOf(loki), 2_902_042L, C.TIME_UNSET))

        val closed = SkipSegment(SkipSegmentKind.CREDITS, startMs = 3_100_000L, endMs = 3_400_000L)
        assertEquals(closed, creditsUpNextSegment(listOf(closed), 3_100_000L, hour))
        assertEquals(null, activeSkipSegment(listOf(loki), 2_902_042L, SkipSegmentKind.CREDITS))
        assertEquals(null, nextPostCreditsOffer(listOf(loki), 2_902_042L, duration, true, null, null))
    }

    @Test
    fun `credits guard never measures against a growing hls window`() {
        val hour = 3_600_000L
        assertEquals(hour, trustedRuntimeMs(hour, 600_000L, nativeIsGrowingHlsWindow = true))
        assertEquals(hour, trustedRuntimeMs(hour, C.TIME_UNSET, nativeIsGrowingHlsWindow = false))
        assertEquals(hour, trustedRuntimeMs(null, hour, nativeIsGrowingHlsWindow = false))
        assertEquals(null, trustedRuntimeMs(null, 600_000L, nativeIsGrowingHlsWindow = true))
        assertEquals(null, trustedRuntimeMs(null, C.TIME_UNSET, nativeIsGrowingHlsWindow = false))
        assertEquals(null, trustedRuntimeMs(0L, 0L, nativeIsGrowingHlsWindow = false))

        // No catalog runtime, HLS transcoding ahead of the playhead: a bogus
        // open-ended marker at 5:00 or 20:00 would pass if the window
        // (playhead x2, or playhead + buffer) stood in for the runtime.
        val atFive = SkipSegment(SkipSegmentKind.CREDITS, startMs = 300_000L, endMs = null)
        val atTwenty = SkipSegment(SkipSegmentKind.CREDITS, startMs = 1_200_000L, endMs = null)
        assertEquals(atFive, creditsUpNextSegment(listOf(atFive), 300_000L, 600_000L))
        assertEquals(atTwenty, creditsUpNextSegment(listOf(atTwenty), 1_200_000L, 1_230_000L))
        val unknown = trustedRuntimeMs(null, 600_000L, nativeIsGrowingHlsWindow = true) ?: 0L
        assertEquals(null, creditsUpNextSegment(listOf(atFive), 300_000L, unknown))
        assertEquals(null, creditsUpNextSegment(listOf(atTwenty), 1_200_000L, unknown))
        // The same markers stay rejected once the catalog runtime is known.
        assertEquals(null, creditsUpNextSegment(listOf(atTwenty), 1_200_000L, trustedRuntimeMs(hour, 1_230_000L, true)!!))
    }

    @Test
    fun `intro may begin with episode but must have a skip target`() {
        val openingIntro = SkipSegment(SkipSegmentKind.INTRO, startMs = null, endMs = 15_000L)
        val openEndedIntro = SkipSegment(SkipSegmentKind.INTRO, startMs = 10_000L, endMs = null)
        val recap = SkipSegment(SkipSegmentKind.RECAP, startMs = 0L, endMs = 20_000L)

        assertEquals(openingIntro, activeIntroSegment(listOf(openingIntro), 0L))
        assertEquals(null, activeIntroSegment(listOf(openEndedIntro, recap), 12_000L))
    }

    @Test
    fun `skip-intro offer tracks the marker under the playhead`() {
        val intro = SkipSegment(SkipSegmentKind.INTRO, startMs = null, endMs = 30_000L)
        val segments = listOf(intro)

        assertEquals(
            intro,
            nextIntroOffer(segments, positionMs = 0L, isEpisode = true, current = null, dismissed = null),
        )
        assertEquals(
            null,
            nextIntroOffer(segments, positionMs = 30_000L, isEpisode = true, current = intro, dismissed = null),
        )
        assertEquals(
            null,
            nextIntroOffer(segments, positionMs = 5_000L, isEpisode = false, current = null, dismissed = null),
        )
    }

    @Test
    fun `dismissed skip-intro offer stays dismissed for the same marker`() {
        val intro = SkipSegment(SkipSegmentKind.INTRO, startMs = null, endMs = 30_000L)
        val segments = listOf(intro)

        assertEquals(
            null,
            nextIntroOffer(segments, positionMs = 12_000L, isEpisode = true, current = null, dismissed = intro),
        )
    }

    @Test
    fun `skip-intro offer survives a poll while the marker is still under the playhead`() {
        // Regression for #102: a rebuffer in an episode's opening seconds used
        // to null the offer out; the offer must persist as long as the
        // playhead is still inside the intro.
        val intro = SkipSegment(SkipSegmentKind.INTRO, startMs = null, endMs = 30_000L)
        val segments = listOf(intro)

        assertEquals(
            intro,
            nextIntroOffer(segments, positionMs = 1_000L, isEpisode = true, current = intro, dismissed = null),
        )
    }

    @Test
    fun `seek inside generated HLS window stays in current player`() {
        assertFalse(shouldRestartHlsPlaybackForSeek(relativeTargetMs = 45_000L, availableDurationMs = 60_000L))
    }

    @Test
    fun `seek beyond generated HLS window starts a session at requested position`() {
        assertTrue(shouldRestartHlsPlaybackForSeek(relativeTargetMs = 90_000L, availableDurationMs = 60_000L))
    }

    @Test
    fun `seek before current HLS session offset starts an earlier session`() {
        assertTrue(shouldRestartHlsPlaybackForSeek(relativeTargetMs = -1L, availableDurationMs = 60_000L))
    }

    @Test
    fun `unknown HLS window duration uses session restart`() {
        assertTrue(shouldRestartHlsPlaybackForSeek(relativeTargetMs = 45_000L, availableDurationMs = C.TIME_UNSET))
    }

    @Test
    fun `generated HLS window that reaches the movie end serves tail seeks locally`() {
        // Session began at 100 min of a 110 min movie; the tail is generated
        // but one segment short of the probed duration.
        assertTrue(hlsWindowReachesMediaEnd(6_000_000L, 593_000L, 6_600_000L))
        assertTrue(hlsWindowReachesMediaEnd(6_000_000L, 599_000L, 6_600_000L))
        assertTrue(hlsWindowReachesMediaEnd(0L, 6_600_000L, 6_600_000L))
        assertTrue(hlsWindowReachesMediaEnd(0L, 6_594_000L, 6_600_000L))
    }

    @Test
    fun `growing HLS window that has not reached the end still restarts`() {
        assertFalse(hlsWindowReachesMediaEnd(0L, 60_000L, 6_600_000L))
        assertFalse(hlsWindowReachesMediaEnd(0L, 6_590_000L, 6_600_000L))
        assertFalse(hlsWindowReachesMediaEnd(0L, C.TIME_UNSET, 6_600_000L))
        assertFalse(hlsWindowReachesMediaEnd(0L, 60_000L, null))
    }

    @Test
    fun `seek past a finished tail clamps inside the generated window`() {
        // Fast-forward to the probed end sits 6s past a playlist that already
        // covers the movie. Clamping avoids a session restart (#484).
        assertEquals(
            6_594_000L,
            localHlsTailSeekMs(
                relativeTargetMs = 6_600_000L,
                availableDurationMs = 6_594_000L,
                positionOffsetMs = 0L,
                fullDurationMs = 6_600_000L,
            ),
        )
        assertEquals(
            599_000L,
            localHlsTailSeekMs(
                relativeTargetMs = 605_000L,
                availableDurationMs = 599_000L,
                positionOffsetMs = 6_000_000L,
                fullDurationMs = 6_600_000L,
            ),
        )
    }

    @Test
    fun `seek beyond a window that is still growing does not clamp`() {
        assertEquals(
            null,
            localHlsTailSeekMs(
                relativeTargetMs = 90_000L,
                availableDurationMs = 60_000L,
                positionOffsetMs = 0L,
                fullDurationMs = 6_600_000L,
            ),
        )
        assertEquals(
            null,
            localHlsTailSeekMs(
                relativeTargetMs = -1L,
                availableDurationMs = 6_600_000L,
                positionOffsetMs = 30_000L,
                fullDurationMs = 6_600_000L,
            ),
        )
        assertEquals(
            null,
            localHlsTailSeekMs(
                relativeTargetMs = 45_000L,
                availableDurationMs = C.TIME_UNSET,
                positionOffsetMs = 0L,
                fullDurationMs = 6_600_000L,
            ),
        )
    }

    @Test
    fun `tail seek is served locally for every segment length and session offset`() {
        val full = 6_600_000L
        for (gap in listOf(2_000L, 4_000L, 6_000L)) {
            for (offset in listOf(0L, 3_000_000L, 6_000_000L)) {
                val available = full - offset - gap
                for (target in listOf(available + 1L, available + 1_000L, full - offset)) {
                    assertEquals(
                        available,
                        localHlsTailSeekMs(target, available, offset, full),
                        "gap=$gap offset=$offset target=$target",
                    )
                }
            }
        }
    }

    @Test
    fun `tail seek never clamps targets inside or before the window or with unknown durations`() {
        val full = 6_600_000L
        // Inside the window and exactly at its edge: no clamp, no restart.
        assertEquals(null, localHlsTailSeekMs(30_000L, 60_000L, 0L, full))
        assertEquals(null, localHlsTailSeekMs(598_000L, 598_000L, 6_000_000L, full))
        // Before the session start always needs an earlier session.
        assertEquals(null, localHlsTailSeekMs(0L, 598_000L, 6_000_000L, full))
        assertEquals(null, localHlsTailSeekMs(-1L, 598_000L, 6_000_000L, full))
        // A window that stops mid-movie must still restart.
        assertEquals(null, localHlsTailSeekMs(5_000_000L, 1_000_000L, 0L, full))
        assertEquals(null, localHlsTailSeekMs(6_500_000L, 60_000L, 3_000_000L, full))
        // Unknown or empty durations cannot prove the window reaches the end.
        assertEquals(null, localHlsTailSeekMs(600_000L, 598_000L, 6_000_000L, null))
        assertEquals(null, localHlsTailSeekMs(600_000L, 0L, 6_000_000L, full))
    }

    @Test
    fun `expired playback session 404 is recovered`() {
        assertTrue(
            shouldRecoverExpiredPlaybackSession(
                errorCode = PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS,
                responseCode = 404,
            ),
        )
    }

    @Test
    fun `other HTTP failures are not treated as expired playback sessions`() {
        assertFalse(
            shouldRecoverExpiredPlaybackSession(
                errorCode = PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS,
                responseCode = 500,
            ),
        )
        assertFalse(
            shouldRecoverExpiredPlaybackSession(
                errorCode = PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED,
                responseCode = 404,
            ),
        )
    }

    @Test
    fun `server failure statuses are retried but permanent asset errors are not`() {
        assertTrue(isServerOfflineHttpStatus(500))
        assertTrue(isServerOfflineHttpStatus(503))
        assertFalse(isServerOfflineHttpStatus(404))
        assertFalse(isServerOfflineHttpStatus(416))
    }

    @Test
    fun `interrupted transport chains are recognized as server outages`() {
        assertTrue(isServerOfflineLoadError(EOFException("truncated response")))
        assertTrue(isServerOfflineLoadError(IOException("load failed", SocketException("connection reset"))))
        assertFalse(isServerOfflineLoadError(IOException("malformed media")))
    }

    @Test
    fun `retryable prefetch timeout stays silent when playback remains ready`() {
        val tracker = PlaybackOutageTracker()

        assertEquals(null, tracker.onLoadError("timeout", Player.STATE_READY))
        assertTrue(tracker.isPending)
        tracker.onLoadCompleted()

        assertFalse(tracker.isPending)
        assertEquals(null, tracker.onPlaybackStateChanged(Player.STATE_BUFFERING))
    }

    @Test
    fun `retryable load failure reports only after buffer is exhausted`() {
        val tracker = PlaybackOutageTracker()

        assertEquals(null, tracker.onLoadError("connection reset", Player.STATE_READY))
        assertEquals("connection reset", tracker.onPlaybackStateChanged(Player.STATE_BUFFERING))
        assertEquals(null, tracker.onPlaybackStateChanged(Player.STATE_BUFFERING))
    }

    @Test
    fun `retryable load failure reports immediately when already buffering`() {
        val tracker = PlaybackOutageTracker()

        assertEquals("timeout", tracker.onLoadError("timeout", Player.STATE_BUFFERING))
    }

    @Test
    fun `first skip press in a burst targets from the live playhead`() {
        assertEquals(
            120_000L,
            coalescedSeekTargetMs(pendingTargetMs = null, currentPositionMs = 60_000L, deltaMs = 60_000L),
        )
    }

    @Test
    fun `a burst of skip presses accumulates off the pending target, not the stale playhead`() {
        // Regression for #443: mashing/holding skip used to fire one real
        // Player.seekTo per key-repeat tick. Every press here must stack onto
        // the not-yet-committed target rather than the player's live
        // position, which stays put until the coalesced seek commits.
        var pending = coalescedSeekTargetMs(pendingTargetMs = null, currentPositionMs = 0L, deltaMs = 60_000L)
        pending = coalescedSeekTargetMs(pendingTargetMs = pending, currentPositionMs = 0L, deltaMs = 60_000L)
        pending = coalescedSeekTargetMs(pendingTargetMs = pending, currentPositionMs = 0L, deltaMs = 60_000L)

        assertEquals(180_000L, pending)
    }

    @Test
    fun `coalesced skip-back target never goes negative`() {
        assertEquals(
            0L,
            coalescedSeekTargetMs(pendingTargetMs = null, currentPositionMs = 10_000L, deltaMs = -60_000L),
        )
    }
}
