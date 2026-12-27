package app.swarm.tv.app.ui.screens

import android.view.KeyEvent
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
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Issue #784: "Keep the current content on screen while new results are prepared.
 * No blank page or loading flash, and focus and scroll position stay put."
 * A viewer picks a category and presses DOWN at once. The page used to change
 * before the next press was read, so DOWN always reached the picked category's
 * first title. How long the page takes to prepare must not change that.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w960dp-h540dp-land-television")
class CategoryPickDownTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val scheduler = TestCoroutineScheduler()

    private fun movies(genre: String) = (11..17).map {
        val key = "$genre-$it"
        MergedEntry(key, listOf("server"), CatalogEntry(key, key, MediaKind.MOVIE, key, size = 1, genres = listOf(genre)))
    }

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    private fun prepare() {
        repeat(6) {
            compose.waitForIdle()
            scheduler.advanceUntilIdle()
        }
        compose.waitForIdle()
    }

    private fun focused(): List<String?> = compose.onAllNodes(isFocused()).fetchSemanticsNodes()
        .map { it.config.getOrNull(SemanticsProperties.TestTag) }

    @Test
    fun `down after changing the category reaches the new page's first title, however long it takes`() {
        val library = movies("Drama") + movies("Western")
        val card = UatTestTags.CARD_MOVIE_PREFIX
        class Case(val label: String, val picked: String?, val key: Int, val focus: String)
        val cases = listOf(
            Case("picked", null, KeyEvent.KEYCODE_DPAD_CENTER, card + "Western-11"),
            Case("picked again to leave it", "Western", KeyEvent.KEYCODE_DPAD_CENTER, card + "Drama-11"),
            Case("left with Back", "Western", KeyEvent.KEYCODE_BACK, card + "Drama-11"),
        )
        val visits = cases.flatMap { listOf(it to true, it to false) }
        val pages = visits.map { CatalogPageCache(StandardTestDispatcher(scheduler)) }
        var current by mutableStateOf(0)
        compose.setContent {
            key(current) {
                CatalogScreen(
                    entries = library, loading = false, unreachable = emptyList(), playbackError = null,
                    artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
                    onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
                    onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {},
                    onBack = {}, watchStates = emptyMap(), watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
                    preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
                    initialBrowseState = CatalogBrowseState(genreFilter = visits[current].first.picked),
                    pages = pages[current],
                )
            }
        }

        val results = visits.mapIndexed { index, (case, readyFirst) ->
            compose.runOnUiThread { current = index }
            prepare()
            press(KeyEvent.KEYCODE_DPAD_UP)
            val tiles = focused()
            if (tiles == listOf(UatTestTags.FILTER_GENRE_PREFIX + "Drama")) press(KeyEvent.KEYCODE_DPAD_RIGHT)
            assertEquals("${case.label}: on the tile", listOf(UatTestTags.FILTER_GENRE_PREFIX + "Western"), focused())
            if (case.key == KeyEvent.KEYCODE_BACK) {
                compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
                compose.waitForIdle()
            } else press(case.key)
            if (readyFirst) prepare()
            press(KeyEvent.KEYCODE_DPAD_DOWN)
            prepare()
            "${case.label}, page ready ${if (readyFirst) "before" else "after"} DOWN: ${focused()}"
        }
        assertEquals(
            visits.map { (case, readyFirst) ->
                "${case.label}, page ready ${if (readyFirst) "before" else "after"} DOWN: ${listOf(case.focus)}"
            }.joinToString("\n"),
            results.joinToString("\n"),
        )
    }
}
