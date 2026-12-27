package app.swarm.tv.app.ui.screens

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.app.data.applyKidMode
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Issue #784: "A title that Kid Mode blocks is never shown, even for a moment."
 * The rules stay the same, but a movie's rating is corrected while the viewer
 * is on another screen. The library handed to the screen no longer has it; the
 * page kept from the last visit does.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w960dp-h540dp-land-television")
class BlockedTitleReturnTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val rules = KidModeSettings(true, "hash", "salt", MediaKind.entries.toSet(), null, "PG", null)

    private fun library(rating: String) = applyKidMode(
        listOf("family" to "PG", "corrected" to rating).map { (key, rated) ->
            MergedEntry(key, listOf("server"), CatalogEntry(key, key, MediaKind.MOVIE, key, size = 1, rating = rated))
        },
        rules,
    )

    @Test
    fun `a movie Kid Mode came to block while the viewer was away is not shown on the way back`() {
        val scheduler = TestCoroutineScheduler()
        val pages = CatalogPageCache(StandardTestDispatcher(scheduler))
        var onScreen by mutableStateOf(true)
        var entries by mutableStateOf(library("PG"))
        compose.setContent {
            if (onScreen) CatalogScreen(
                entries = entries, loading = false, unreachable = emptyList(), playbackError = null,
                artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
                onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
                onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {},
                onBack = {}, watchStates = emptyMap(), watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
                preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
                restriction = rules, pages = pages,
            )
        }
        fun cards(key: String) =
            compose.onAllNodesWithTag(UatTestTags.CARD_MOVIE_PREFIX + key).fetchSemanticsNodes().size
        fun prepare() = repeat(4) {
            compose.waitForIdle()
            scheduler.advanceUntilIdle()
            compose.waitForIdle()
        }
        prepare()
        assertEquals("both allowed at first", listOf(1, 1), listOf(cards("family"), cards("corrected")))

        compose.runOnUiThread { onScreen = false }
        compose.waitForIdle()
        compose.runOnUiThread {
            entries = library("R")
            onScreen = true
        }
        compose.waitForIdle()
        assertEquals("blocked movie on screen while the new page is prepared", 0, cards("corrected"))
        prepare()
        assertEquals("once the new page is up", listOf(1, 0), listOf(cards("family"), cards("corrected")))
    }
}
