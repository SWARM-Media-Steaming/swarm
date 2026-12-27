package app.swarm.tv.app.ui.screens

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.watch.WatchState
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Issue #784: "Titles, order, shelves, previews and focus memory stay the same."
 * The viewer plays from Continue Watching, so the library screen leaves and
 * comes back with newer watch history. The page is prepared after the screen is
 * already up, as it is on a TV.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w960dp-h540dp-land-television")
class ReturnToLibraryFocusTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun movie(key: String) =
        MergedEntry(key, listOf("server"), CatalogEntry(key, key, MediaKind.MOVIE, key, size = 1))

    private val library = listOf(movie("a"), movie("b"), movie("c"))
    private val scheduler = TestCoroutineScheduler()

    private fun progress(position: Double, updatedAt: Long, watched: Boolean = false) =
        WatchState(position, 100.0, watched, updatedAt)

    private fun continueCard(key: String) = UatTestTags.CARD_QUICK_ACCESS_PREFIX + "continue-movie-" + key

    private fun settle() {
        repeat(6) {
            compose.waitForIdle()
            scheduler.advanceUntilIdle()
        }
        compose.waitForIdle()
    }

    private fun focused(): List<String?> = compose.onAllNodes(isFocused()).fetchSemanticsNodes()
        .map { it.config.getOrNull(SemanticsProperties.TestTag) }

    @Test
    fun `back from Continue Watching focuses the same card as before the change`() {
        class Case(
            val label: String,
            val before: Map<String, WatchState>,
            val after: Map<String, WatchState>,
            val focusedBefore: String,
            val focusedAfter: String,
        )
        val cases = listOf(
            Case(
                "the title just watched has moved to the front of the row",
                before = mapOf("a" to progress(10.0, 1), "b" to progress(10.0, 2)),
                after = mapOf("a" to progress(20.0, 3), "b" to progress(10.0, 2)),
                focusedBefore = continueCard("b"),
                focusedAfter = continueCard("a"),
            ),
            Case(
                "the title just watched is finished, so the row is gone",
                before = mapOf("a" to progress(90.0, 1)),
                after = mapOf("a" to progress(100.0, 3, watched = true)),
                focusedBefore = continueCard("a"),
                focusedAfter = UatTestTags.CARD_MOVIE_PREFIX + "a",
            ),
        )

        var current by mutableStateOf(0)
        var onScreen by mutableStateOf(true)
        var watch by mutableStateOf(cases[0].before)
        val pages = cases.map { CatalogPageCache(StandardTestDispatcher(scheduler)) }
        compose.setContent {
            if (onScreen) key(current) {
                CatalogScreen(
                    entries = library, loading = false, unreachable = emptyList(), playbackError = null,
                    artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
                    onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
                    onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {},
                    onBack = {}, watchStates = watch, watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
                    preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
                    pages = pages[current],
                )
            }
        }

        val results = cases.mapIndexed { index, case ->
            compose.runOnUiThread {
                current = index
                watch = case.before
                onScreen = true
            }
            settle()
            assertEquals("${case.label}: before playing", listOf(case.focusedBefore), focused())

            compose.runOnUiThread { onScreen = false }
            compose.waitForIdle()
            compose.runOnUiThread {
                watch = case.after
                onScreen = true
            }
            settle()
            val result = "${case.label}: ${focused()}"
            compose.runOnUiThread { onScreen = false }
            compose.waitForIdle()
            result
        }

        assertEquals(cases.map { "${it.label}: ${listOf(it.focusedAfter)}" }, results)
    }
}
