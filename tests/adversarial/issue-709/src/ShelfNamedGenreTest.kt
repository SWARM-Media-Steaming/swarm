package app.swarm.mobile.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import org.junit.Test

/**
 * Issue #709: "Movies, Shows and Music with the same shelves, Browse All, genres, search, Continue
 * Watching, Watchlist, likes and Recently Added as Fire TV." Genres come from the owner's own files,
 * so one can share a shelf's name. Fire TV copes with that
 * (test_browse_all_category_title_boundaries.py).
 */
class ShelfNamedGenreTest : ScreenTest() {
    @Test
    fun `a genre called like one of the app's own shelves does not stop the library from showing`() {
        platform.servers.libraries[STUDIO.certFingerprint] = (1..6).map {
            movie("Bees $it").copy(genres = listOf("Top Rated", "Recently Added"), addedAtMs = it.toLong())
        }
        platform.nearby.value = listOf(STUDIO)
        val model = start()
        model.saved.homeServers.value = listOf(STUDIO)
        model.refresh()
        screen.waitForIdle()
        screen.onAllNodesWithText("Bees 1").onFirst().assertIsDisplayed()
    }
}
