package app.swarm.tv.app.ui.screens

import android.content.Context
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.app.data.applyKidMode
import app.swarm.tv.app.ui.ArtworkCache
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.artworkRequestCacheKey
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.watch.WatchState
import coil.intercept.Interceptor
import coil.request.CachePolicy
import coil.request.ImageRequest
import coil.request.ImageResult
import coil.request.SuccessResult
import coil.size.Size
import java.security.MessageDigest
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w960dp-h540dp-land-television")
class BrowseSmoothnessTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun movie(key: String) =
        MergedEntry(key, listOf("server"), CatalogEntry(key, key, MediaKind.MOVIE, key, size = 1))

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    @Test
    fun `moving focus in a grid redraws only the two cards involved, however many there are`() {
        val drawn = mutableListOf<String?>()
        var movies by mutableStateOf(emptyList<MergedEntry>())
        compose.setContent {
            CompositionLocalProvider(LocalGridCardDrawn provides { drawn += it }) {
                key(movies.size) { MovieShelfScreen(movies, artworkUrl = { null }, onOpenMovie = {}, onBack = {}) }
            }
        }
        for (count in listOf(5, 40)) {
            movies = (10 until 10 + count).map { movie("m$it") }
            compose.waitForIdle()
            drawn.clear()
            press(KeyEvent.KEYCODE_DPAD_RIGHT)
            assertEquals("$count movies", setOf("m10", "m11"), drawn.toSet())
        }
    }

    @Test
    fun `the page stays up during preparation unless Kid Mode could hide a title`() {
        val scheduler = TestCoroutineScheduler()
        val pages = CatalogPageCache(StandardTestDispatcher(scheduler))
        fun library(rating: String) = listOf("allowed" to "PG", "blocked" to rating).map { (key, rated) ->
            val movie = movie(key)
            movie.copy(entry = movie.entry.copy(rating = rated))
        }
        var entries by mutableStateOf(library("PG"))
        var restriction by mutableStateOf<KidModeSettings?>(null)
        var onScreen by mutableStateOf(true)
        compose.setContent {
            if (onScreen) CatalogScreen(
                entries = entries, loading = false, unreachable = emptyList(), playbackError = null,
                artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
                onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
                onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {},
                onBack = {}, watchStates = emptyMap(), watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
                preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
                restriction = restriction, pages = pages,
            )
        }
        fun cards(key: String) =
            compose.onAllNodesWithTag(UatTestTags.CARD_MOVIE_PREFIX + key).fetchSemanticsNodes().size
        fun prepare() {
            compose.waitForIdle()
            scheduler.advanceUntilIdle()
            compose.waitForIdle()
        }
        prepare()
        assertEquals(1, cards("blocked"))

        entries = library("PG") + movie("new")
        compose.waitForIdle()
        assertEquals(listOf(1, 0), listOf(cards("blocked"), cards("new")))
        prepare()
        assertEquals(1, cards("new"))

        val rules = KidModeSettings(true, "hash", "salt", setOf(MediaKind.MOVIE), null, "PG", null)
        for (case in listOf("stricter rules", "rating corrected while browsing", "rating corrected while away")) {
            if (case != "stricter rules") {
                entries = applyKidMode(library("PG"), rules)
                prepare()
                assertEquals(case, 1, cards("blocked"))
            }
            if (case == "rating corrected while away") {
                compose.runOnUiThread { onScreen = false }
                compose.waitForIdle()
            }
            compose.runOnUiThread {
                restriction = rules
                entries = applyKidMode(library("R"), rules)
                onScreen = true
            }
            compose.waitForIdle()
            assertEquals(case, 0, cards("blocked"))
            prepare()
            assertEquals(case, listOf(0, 1), listOf(cards("blocked"), cards("allowed")))
        }
    }

    @Test
    fun `coming back to the library focuses the title that belongs first now, or the one left from`() {
        fun progress(updatedAt: Long, watched: Boolean = false) = WatchState(10.0, 100.0, watched, updatedAt)
        fun continuing(key: String) = UatTestTags.CARD_QUICK_ACCESS_PREFIX + "continue-movie-" + key
        fun card(key: String) = UatTestTags.CARD_MOVIE_PREFIX + key
        class Case(
            val label: String, val before: Map<String, WatchState>, val after: Map<String, WatchState>,
            val focus: String, val leftFrom: String? = null,
        )
        val cases = listOf(
            Case("moved to the front", mapOf("a" to progress(1), "b" to progress(2)),
                mapOf("a" to progress(3), "b" to progress(2)), continuing("a")),
            Case("finished, so its row is gone", mapOf("a" to progress(1)),
                mapOf("a" to progress(3, watched = true)), card("a")),
            Case("started, so its row is new", emptyMap(), mapOf("c" to progress(3)), continuing("c")),
            Case("left from a card further down", emptyMap(), mapOf("c" to progress(3)), card("c"), leftFrom = "c"),
        )
        val scheduler = TestCoroutineScheduler()
        val pages = cases.map { CatalogPageCache(StandardTestDispatcher(scheduler)) }
        var current by mutableStateOf(0)
        var onScreen by mutableStateOf(false)
        var watched by mutableStateOf(emptyMap<String, WatchState>())
        compose.setContent {
            if (onScreen) key(current) {
                CatalogScreen(
                    entries = listOf(movie("a"), movie("b"), movie("c")), loading = false, unreachable = emptyList(),
                    playbackError = null, artworkUrl = { null }, artistPhotoUrl = { null }, onOpenMovie = {},
                    onOpenMovieShelf = { _, _, _ -> }, onOpenArtistShelf = { _, _, _ -> }, onOpenArtist = { _, _ -> },
                    onOpenShowShelf = { _, _, _ -> }, onOpenShow = { _, _ -> }, onOpenSwarm = {}, onOpenBuzz = {},
                    onBack = {}, initialFocusMovieKey = cases[current].leftFrom, watchStates = watched,
                    watchlistKeys = emptySet(), onPlay = {}, onPlayPaused = {},
                    preview = { null }, onStartPreview = {}, onStopPreview = {}, onPreviewFinished = {},
                    pages = pages[current],
                )
            }
        }
        fun visit(index: Int, states: Map<String, WatchState>) {
            compose.runOnUiThread {
                current = index
                watched = states
                onScreen = true
            }
            repeat(4) {
                compose.waitForIdle()
                scheduler.advanceUntilIdle()
            }
            compose.waitForIdle()
        }
        cases.forEachIndexed { index, case ->
            visit(index, case.before)
            compose.runOnUiThread { onScreen = false }
            compose.waitForIdle()
            visit(index, case.after)
            val focused = compose.onAllNodes(isFocused()).fetchSemanticsNodes()
                .map { it.config.getOrNull(SemanticsProperties.TestTag) }
            assertEquals(case.label, listOf(case.focus), focused)
            compose.runOnUiThread { onScreen = false }
            compose.waitForIdle()
        }
    }

    @Test
    fun `an arrow pressed while the picked category is prepared still counts`() {
        fun card(key: String) = UatTestTags.CARD_MOVIE_PREFIX + key
        fun tile(genre: String) = UatTestTags.FILTER_GENRE_PREFIX + genre
        class Case(val label: String, val picked: String?, val presses: List<Int>, val arrow: Int, val focus: String)
        val center = KeyEvent.KEYCODE_DPAD_CENTER
        val down = KeyEvent.KEYCODE_DPAD_DOWN
        val cases = listOf(
            Case("picked, then down", null, listOf(center), down, card("Drama-1")),
            Case("picked, then right", null, listOf(center), KeyEvent.KEYCODE_DPAD_RIGHT, tile("Western")),
            Case("picked again to leave it, then down", "Drama", listOf(center), down, card("Action-1")),
            Case("left from a title with Back, then down", "Drama", listOf(down, KeyEvent.KEYCODE_BACK), down,
                card("Action-1")),
        )
        // Categories with as many titles each are listed by name: Action, Drama, Western.
        val library = listOf("Action", "Drama", "Western").flatMap { genre ->
            (1..2).map { movie("$genre-$it").let { m -> m.copy(entry = m.entry.copy(genres = listOf(genre))) } }
        }
        val scheduler = TestCoroutineScheduler()
        val pages = cases.map { CatalogPageCache(StandardTestDispatcher(scheduler)) }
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
                    initialBrowseState = CatalogBrowseState(genreFilter = cases[current].picked), pages = pages[current],
                )
            }
        }
        fun prepare() {
            repeat(4) {
                compose.waitForIdle()
                scheduler.advanceUntilIdle()
            }
            compose.waitForIdle()
        }
        fun focused() = compose.onAllNodes(isFocused()).fetchSemanticsNodes()
            .map { it.config.getOrNull(SemanticsProperties.TestTag) }
        cases.forEachIndexed { index, case ->
            compose.runOnUiThread { current = index }
            prepare()
            press(KeyEvent.KEYCODE_DPAD_UP)
            if (focused() == listOf(tile("Action"))) press(KeyEvent.KEYCODE_DPAD_RIGHT)
            assertEquals("${case.label}: before", listOf(tile("Drama")), focused())
            case.presses.forEach { key ->
                if (key != KeyEvent.KEYCODE_BACK) press(key) else {
                    compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
                    compose.waitForIdle()
                }
            }
            press(case.arrow)
            prepare()
            assertEquals(case.label, listOf(case.focus), focused())
        }
    }

    @Test
    fun `artwork saved before is still fresh, and each image is hashed at most once`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        fun url(name: String) = "http://127.0.0.1:41001/server/art/$name/poster?v=1"
        // The name the app has always saved a fetch time under.
        val savedName = MessageDigest.getInstance("SHA-256")
            .digest(artworkRequestCacheKey(url("saved")).toByteArray())
            .joinToString("") { "%02x".format(it) }
        context.getSharedPreferences("swarm_artwork_fetch_times", Context.MODE_PRIVATE)
            .edit().putLong(savedName, System.currentTimeMillis()).commit()

        val hashes = AtomicInteger()
        val firstHash = CountDownLatch(1)
        val secondRequest = CountDownLatch(1)
        val cache = ArtworkCache(context) { key ->
            hashes.incrementAndGet()
            if (key == artworkRequestCacheKey(url("prefetched"))) {
                firstHash.countDown()
                secondRequest.await(5, TimeUnit.SECONDS)
            }
            MessageDigest.getInstance("SHA-256").digest(key.toByteArray()).joinToString("") { "%02x".format(it) }
        }
        fun load(name: String): CachePolicy {
            lateinit var sent: ImageRequest
            val request = ImageRequest.Builder(context).data(url(name)).build()
            runBlocking {
                cache.intercept(object : Interceptor.Chain {
                    override val request = request
                    override val size = Size.ORIGINAL
                    override fun withSize(size: Size) = this
                    override fun withRequest(request: ImageRequest) = this
                    override suspend fun proceed(request: ImageRequest): ImageResult {
                        sent = request
                        return SuccessResult(
                            android.graphics.drawable.ColorDrawable(), request, coil.decode.DataSource.DISK,
                        )
                    }
                })
            }
            return sent.diskCachePolicy
        }

        assertEquals(CachePolicy.ENABLED, load("saved"))
        assertEquals(CachePolicy.WRITE_ONLY, load("unseen"))
        assertEquals(CachePolicy.ENABLED, load("unseen"))
        load("saved")
        assertEquals(2, hashes.get())

        // A visible card may request the same image while prefetch is hashing it.
        val policies = runBlocking {
            val prefetch = async(Dispatchers.IO) { load("prefetched") }
            check(firstHash.await(5, TimeUnit.SECONDS))
            val card = async(Dispatchers.IO) {
                secondRequest.countDown()
                load("prefetched")
            }
            awaitAll(prefetch, card)
        }
        assertEquals(setOf(CachePolicy.WRITE_ONLY, CachePolicy.ENABLED), policies.toSet())
        assertEquals(3, hashes.get())
    }
}
