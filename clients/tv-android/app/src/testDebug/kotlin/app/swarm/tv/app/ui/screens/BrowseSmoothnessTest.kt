package app.swarm.tv.app.ui.screens

import android.content.Context
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.app.ui.ArtworkCache
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.artworkRequestCacheKey
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import coil.intercept.Interceptor
import coil.request.CachePolicy
import coil.request.ImageRequest
import coil.request.ImageResult
import coil.request.SuccessResult
import coil.size.Size
import java.security.MessageDigest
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
    fun `the page stays up while the next is prepared, but never one from other family mode rules`() {
        val scheduler = TestCoroutineScheduler()
        val pages = CatalogPageCache(StandardTestDispatcher(scheduler))
        var entries by mutableStateOf(listOf(movie("allowed"), movie("blocked")))
        var restriction by mutableStateOf<KidModeSettings?>(null)
        compose.setContent {
            CatalogScreen(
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

        entries = listOf(movie("allowed"), movie("blocked"), movie("new"))
        compose.waitForIdle()
        assertEquals(listOf(1, 0), listOf(cards("blocked"), cards("new")))
        prepare()
        assertEquals(1, cards("new"))

        compose.runOnUiThread {
            restriction = KidModeSettings(true, "hash", "salt", emptySet(), null, null, null)
            entries = listOf(movie("allowed"))
        }
        compose.waitForIdle()
        assertEquals(listOf(0, 0), listOf(cards("blocked"), cards("allowed")))
        prepare()
        assertEquals(listOf(0, 1), listOf(cards("blocked"), cards("allowed")))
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

        var hashes = 0
        val cache = ArtworkCache(context) { key ->
            hashes++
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
        assertEquals(2, hashes)
    }
}
