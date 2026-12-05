package app.swarm.tv.app.uat

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import app.swarm.tv.app.ui.UatTestTags
import org.junit.Test

/**
 * Issue #578 (follow-up to #577): fast-forwarding through a movie left the
 * playback scrub bar stuck on screen — no button press dismissed it.
 *
 * The fix keeps the overlay on its own timeout (independent of the
 * coalesced seek commit, so a seek failure cannot strand it) and makes Back
 * dismiss the overlay instead of pausing. This test drives both paths on a
 * real Fire TV: Back dismisses the bar while playback continues, and a
 * fresh fast-forward bar clears itself without any further input.
 */
class MovieScrubDismissUatTest : UatTestBase() {

    @Test
    fun testScrubBarDismisses() {
        navigateDownUntilTag(UatTestTags.SHELF_MOVIES)
        val movieTag = requireNotNull(composeTestRule.firstTagStartingWith(UatTestTags.CARD_MOVIE_PREFIX))
        selectTagWithDpad(movieTag)
        waitForTag(UatTestTags.MOVIE_DETAIL_ARTWORK)
        selectTagWithDpad(UatTestTags.MOVIE_DETAIL_PLAY_BUTTON)
        waitForTag(UatTestTags.PLAYER_SURFACE)
        focusTag(UatTestTags.PLAYER_SURFACE)

        // Let real playback settle before scrubbing.
        Thread.sleep(5_000)

        // Fast-forward shows the scrub bar; Back must dismiss the bar while
        // playback continues on the bare playing surface (#577).
        pressDpadRight()
        waitForTag(UatTestTags.PLAYER_SCRUB_OVERLAY)
        composeTestRule.onNodeWithTag(UatTestTags.PLAYER_SCRUB_OVERLAY).assertIsDisplayed()
        pressBack()
        waitForTagGone(UatTestTags.PLAYER_SCRUB_OVERLAY)
        composeTestRule.onNodeWithTag(UatTestTags.PLAYER_SURFACE).assertIsDisplayed()

        // A fresh fast-forward bar must clear itself with no further input.
        pressDpadRight()
        waitForTag(UatTestTags.PLAYER_SCRUB_OVERLAY)
        waitForTagGone(UatTestTags.PLAYER_SCRUB_OVERLAY, timeoutMs = 10_000)
        composeTestRule.onNodeWithTag(UatTestTags.PLAYER_SURFACE).assertIsDisplayed()

        exitPlaybackTo(UatTestTags.MOVIE_DETAIL_ARTWORK)
        pressBack() // movie detail -> browse
        waitForTag(UatTestTags.SHELF_MOVIES)
    }
}
