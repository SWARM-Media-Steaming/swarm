package app.swarm.mobile.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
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
            artwork("Bees").assertIsDisplayed()
        }
    }

    @Test
    fun `genres named like the app's own shelves still show the library`() {
        // Six titles make a genre a row of its own, next to the app's row of the same name.
        platform.servers.libraries[STUDIO.certFingerprint] = (1..6).map {
            movie("Bees $it").copy(genres = listOf("Top Rated", "Recently Added"), addedAtMs = it.toLong())
        }
        platform.nearby.value = listOf(STUDIO)
        val model = start()
        model.saved.homeServers.value = listOf(STUDIO)
        model.refresh()
        screen.waitForIdle()

        val poster = artwork("Bees 1").assertIsDisplayed()
        val size = poster.fetchSemanticsNode().size
        assertEquals(2f / 3f, size.width.toFloat() / size.height, absoluteTolerance = 0.01f)
    }
}
