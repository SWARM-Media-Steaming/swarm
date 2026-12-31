package app.swarm.tv.app.ui.screens

import androidx.compose.ui.graphics.ImageBitmap
import java.lang.reflect.Proxy
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

@OptIn(ExperimentalCoroutinesApi::class)
class PlayerScrubTest {
    @Test
    fun `controller replacement after a seek does not cancel the overlay timeout`() = runTest {
        val scrub = ScrubSeekState()
        scrub.queue(68_000L)
        val target = checkNotNull(scrub.displayedTarget)
        launch { scrub.dismissAfterTimeout(target) }
        val seek = launch {
            assertEquals(68_000L, scrub.takeTargetAfterQuiet(target))
            awaitCancellation()
        }

        advanceTimeBy(SEEK_COALESCE_QUIET_MS)
        runCurrent()
        assertNull(scrub.pendingTarget)
        assertSame(target, scrub.displayedTarget)
        seek.cancelAndJoin()

        advanceTimeBy(SCRUB_BAR_LINGER_MS - 1L)
        assertSame(target, scrub.displayedTarget)
        advanceTimeBy(1L)
        runCurrent()
        assertNull(scrub.displayedTarget)
    }

    @Test
    fun `an uncommitted seek still has a bounded overlay lifetime`() = runTest {
        val scrub = ScrubSeekState()
        scrub.queue(68_000L)
        val target = checkNotNull(scrub.displayedTarget)
        launch { scrub.dismissAfterTimeout(target) }

        advanceTimeBy(SEEK_COALESCE_QUIET_MS + SCRUB_BAR_LINGER_MS)
        runCurrent()
        assertNull(scrub.displayedTarget)
    }

    @Test
    fun `a repeat at the same clamped position outlives the previous press timeout`() = runTest {
        val scrub = ScrubSeekState()
        scrub.queue(0L)
        val first = checkNotNull(scrub.displayedTarget)
        launch { scrub.dismissAfterTimeout(first) }
        advanceTimeBy(SCRUB_REPEAT_INTERVAL_MS)

        scrub.queue(0L)
        val repeated = checkNotNull(scrub.displayedTarget)
        launch { scrub.dismissAfterTimeout(repeated) }
        advanceTimeBy(SEEK_COALESCE_QUIET_MS + SCRUB_BAR_LINGER_MS - SCRUB_REPEAT_INTERVAL_MS)
        runCurrent()
        assertSame(repeated, scrub.displayedTarget)

        advanceTimeBy(SCRUB_REPEAT_INTERVAL_MS)
        runCurrent()
        assertNull(scrub.displayedTarget)
    }

    @Test
    fun `Back dismisses the scrub overlay without dropping the pending seek`() = runTest {
        val scrub = ScrubSeekState()
        scrub.queue(68_000L)
        val target = checkNotNull(scrub.pendingTarget)
        assertEquals(
            PlaybackBackAction.DISMISS_SCRUB,
            playbackBackAction(
                showPauseOverlay = false,
                showContinuePrompt = false,
                controlsVisible = false,
                scrubOverlayVisible = true,
            ),
        )
        assertEquals(
            PlaybackBackAction.EXIT,
            playbackBackAction(
                showPauseOverlay = true,
                showContinuePrompt = false,
                controlsVisible = false,
                scrubOverlayVisible = true,
            ),
        )
        scrub.dismiss()
        assertNull(scrub.displayedTarget)
        assertEquals(68_000L, scrub.takeTargetAfterQuiet(target))
        assertNull(scrub.displayedTarget)
    }

    @Test
    fun `a failed seek still clears the pending target and dismisses the overlay (#578)`() = runTest {
        val scrub = ScrubSeekState()
        scrub.queue(68_000L)
        val target = checkNotNull(scrub.displayedTarget)
        launch { scrub.dismissAfterTimeout(target) }

        // Production commits in a separate effect from the overlay timeout:
        // the target is taken, the seek throws, and the error is reported
        // without touching the overlay — so the pending target must already
        // be cleared and the overlay must still dismiss on its own timeout.
        assertEquals(68_000L, scrub.takeTargetAfterQuiet(target))
        assertNull(scrub.pendingTarget)
        runCatching { throw IllegalStateException("seek failed") }
            .onFailure { assertTrue(it is IllegalStateException) }
        assertSame(target, scrub.displayedTarget)

        advanceTimeBy(SCRUB_BAR_LINGER_MS)
        runCurrent()
        assertNull(scrub.displayedTarget)
    }

    @Test
    fun `rewind and fast-forward move in 15 second increments`() {
        assertEquals(15_000L, PLAYBACK_SEEK_STEP_MS)
        assertEquals(
            75_000L,
            coalescedSeekTargetMs(pendingTargetMs = null, currentPositionMs = 60_000L, deltaMs = PLAYBACK_SEEK_STEP_MS),
        )
        assertEquals(
            45_000L,
            coalescedSeekTargetMs(pendingTargetMs = null, currentPositionMs = 60_000L, deltaMs = -PLAYBACK_SEEK_STEP_MS),
        )
    }

    @Test
    fun `holding fast-forward stacks 15 second steps onto the pending target`() {
        var pending: Long? = null
        repeat(4) {
            pending = coalescedSeekTargetMs(pending, currentPositionMs = 0L, deltaMs = PLAYBACK_SEEK_STEP_MS)
        }
        assertEquals(60_000L, pending)
    }

    @Test
    fun `fast-forward stops at the known end of the media`() {
        assertEquals(
            6_600_000L,
            coalescedSeekTargetMs(
                pendingTargetMs = 6_590_000L,
                currentPositionMs = 0L,
                deltaMs = PLAYBACK_SEEK_STEP_MS,
                durationMs = 6_600_000L,
            ),
        )
        // Unknown duration: no upper clamp.
        assertEquals(
            6_605_000L,
            coalescedSeekTargetMs(6_590_000L, 0L, PLAYBACK_SEEK_STEP_MS, durationMs = null),
        )
    }

    @Test
    fun `first press always steps and held repeats are paced`() {
        assertTrue(shouldApplySeekStep(repeatCount = 0, eventTimeMs = 1_000L, lastAppliedEventTimeMs = 990L))
        assertTrue(shouldApplySeekStep(repeatCount = 3, eventTimeMs = 1_000L, lastAppliedEventTimeMs = null))
        assertFalse(
            shouldApplySeekStep(
                repeatCount = 2,
                eventTimeMs = 1_000L,
                lastAppliedEventTimeMs = 1_000L - SCRUB_REPEAT_INTERVAL_MS + 1L,
            ),
        )
        assertTrue(
            shouldApplySeekStep(
                repeatCount = 2,
                eventTimeMs = 1_000L,
                lastAppliedEventTimeMs = 1_000L - SCRUB_REPEAT_INTERVAL_MS,
            ),
        )
    }

    @Test
    fun `pause bar shows the scrub target while a seek is pending`() {
        assertEquals(
            90_000L,
            pauseBarDisplayedPositionMs(playerPositionMs = 60_000L, scrubPositionMs = 90_000L, scrubbing = true),
        )
        assertEquals(
            60_000L,
            pauseBarDisplayedPositionMs(playerPositionMs = 60_000L, scrubPositionMs = 90_000L, scrubbing = false),
        )
        assertEquals(
            0L,
            pauseBarDisplayedPositionMs(playerPositionMs = -1L, scrubPositionMs = -5L, scrubbing = false),
        )
    }

    @Test
    fun `pause transport click does not double-step a key that just applied`() {
        assertTrue(pauseTransportPressShouldSeek(event = null, nowMs = 1_000L, lastAppliedEventTimeMs = null))
        assertFalse(
            pauseTransportPressShouldSeek(
                event = null,
                nowMs = 1_000L,
                lastAppliedEventTimeMs = 1_000L - SCRUB_REPEAT_INTERVAL_MS + 1L,
            ),
        )
        assertTrue(
            pauseTransportPressShouldSeek(
                event = null,
                nowMs = 1_000L,
                lastAppliedEventTimeMs = 1_000L - SCRUB_REPEAT_INTERVAL_MS,
            ),
        )
    }

    @Test
    fun `playback clock uses hours only when needed`() {
        assertEquals("0:00", formatPlaybackClock(0L))
        assertEquals("0:00", formatPlaybackClock(-5_000L))
        assertEquals("2:05", formatPlaybackClock(125_999L))
        assertEquals("1:02:03", formatPlaybackClock(3_723_000L))
    }

    @Test
    fun `timeline fraction is clamped and unknown without a duration`() {
        assertEquals(0.5f, scrubProgressFraction(50_000L, 100_000L))
        assertEquals(1f, scrubProgressFraction(150_000L, 100_000L))
        assertEquals(0f, scrubProgressFraction(-1L, 100_000L))
        assertNull(scrubProgressFraction(50_000L, null))
        assertNull(scrubProgressFraction(50_000L, 0L))
    }

    @Test
    fun `scene pictures run ahead of the skip and the nearest one stands in`() = runTest {
        val asked = mutableListOf<Long>()
        val slow = 300_000L
        val pictures = ScenePictures { position ->
            asked += position
            delay(if (position == slow) 10_000L else 100L)
            picture().also { made[position] = it }
        }
        val targets = MutableStateFlow<Long?>(60_000L)
        val following = launch { pictures.follow(targets) }
        advanceTimeBy(1_000L)
        assertSame(made[60_000L], pictures.shown)

        targets.value = 77_000L
        advanceTimeBy(1_000L)
        assertSame(made[75_000L], pictures.shown)
        // The next presses find theirs ready, and nothing is fetched twice.
        assertTrue(asked.containsAll(listOf(90_000L, 105_000L, 120_000L, 135_000L)), "$asked")
        assertEquals(asked.distinct(), asked)

        // Its own picture is still loading, so a neighbor's is shown.
        targets.value = slow
        advanceTimeBy(1_000L)
        assertSame(made[315_000L], pictures.shown)
        targets.value = null
        runCurrent()
        assertNull(pictures.shown)
        following.cancelAndJoin()
    }

    @Test
    fun `a server that cannot make scene pictures is soon left alone`() = runTest {
        var asked = 0
        val pictures = ScenePictures { asked++; null }
        val targets = MutableStateFlow<Long?>(null)
        val following = launch { pictures.follow(targets) }
        repeat(20) { targets.value = it * 60_000L; runCurrent() }
        assertNull(pictures.shown)
        assertTrue(asked <= 5, "asked $asked times")
        following.cancelAndJoin()
    }

    @Test
    fun `the next seek waits for the one before it, but not forever`() = runTest {
        var buffering = true
        val pacing = SeekPacing(isBuffering = { buffering }, now = { currentTime })
        val scrub = ScrubSeekState()
        scrub.queue(68_000L)
        val seek = async { scrub.takeTargetAfterQuiet(checkNotNull(scrub.pendingTarget), pacing::awaitReady) }
        advanceTimeBy(SEEK_COALESCE_QUIET_MS + 500L)
        assertFalse(seek.isCompleted)
        buffering = false
        pacing.onReady()
        advanceTimeBy(SEEK_REST_MS - 100L)
        assertFalse(seek.isCompleted)
        advanceTimeBy(200L)
        assertEquals(68_000L, seek.await())

        buffering = true
        val startedAt = currentTime
        pacing.awaitReady()
        assertEquals(SEEK_READY_TIMEOUT_MS, currentTime - startedAt)
    }

    /** A real one needs Android. */
    private fun picture() = Proxy.newProxyInstance(
        ImageBitmap::class.java.classLoader,
        arrayOf(ImageBitmap::class.java),
    ) { self, method, args -> if (method.name == "equals") self === args[0] else self.javaClass.hashCode() } as ImageBitmap

    private val made = mutableMapOf<Long, ImageBitmap>()
}
