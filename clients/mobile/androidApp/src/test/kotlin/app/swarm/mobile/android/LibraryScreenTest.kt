package app.swarm.mobile.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.tv.core.catalog.FIRST_LIBRARY_LOAD
import kotlin.test.assertEquals
import kotlinx.coroutines.CompletableDeferred
import org.junit.Test

class LibraryScreenTest : ScreenTest() {
    @Test
    fun `only a library this device has never loaded is said to take longer`() {
        platform.servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees"))
        platform.nearby.value = listOf(STUDIO)
        val model = start()
        model.saved.homeServers.value = listOf(STUDIO)

        listOf("never loaded" to 1, "loaded before" to 0).forEach { (label, times) ->
            val gate = CompletableDeferred<Unit>()
            platform.servers.libraryGate = gate
            model.refresh()
            pass(seconds = 10)
            assertEquals(times, screen.onAllNodesWithText(FIRST_LIBRARY_LOAD).fetchSemanticsNodes().size, label)
            gate.complete(Unit)
            screen.waitForIdle()
            screen.onAllNodesWithText("Bees").onFirst().assertIsDisplayed()
        }
    }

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
