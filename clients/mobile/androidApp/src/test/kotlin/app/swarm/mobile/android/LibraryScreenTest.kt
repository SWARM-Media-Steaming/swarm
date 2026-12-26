package app.swarm.mobile.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import org.junit.Test

class LibraryScreenTest : ScreenTest() {
    @Test
    fun `genres named like the app's own shelves still show the library`() {
        platform.servers.libraries[STUDIO.certFingerprint] =
            listOf(movie("Bees").copy(genres = listOf("Top Rated", "Recently Added"), addedAtMs = 1))
        platform.nearby.value = listOf(STUDIO)
        val model = start()
        model.saved.homeServers.value = listOf(STUDIO)
        model.refresh()
        screen.waitForIdle()

        screen.onAllNodesWithText("Bees").onFirst().assertIsDisplayed()
    }
}
