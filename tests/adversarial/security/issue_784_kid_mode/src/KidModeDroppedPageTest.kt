package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.MediaKind
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * #784: "A title that Kid Mode blocks is never shown, even for a moment."
 * Kid Mode closes the page something was played from when that page's title
 * leaves the library, which can leave the stream with a "Browse All" grid of
 * shows or music behind it. The library behind that grid still has to follow
 * the rules and the ratings.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class KidModeDroppedPageTest {
    // As in KidModeOpenDetailTest, reflection only sets up the shared fixtures.
    private val fixture = SavedLibraryStartupTest()
    @get:Rule val compose = fixture.compose
    private lateinit var model: SwarmViewModel

    private val family = listOf("Family")
    private val adult = CatalogEntry("adult", "fp-adult", MediaKind.MOVIE, "Adult", size = 1, rating = "R", genres = family)
    private val kids = CatalogEntry("kids", "fp-kids", MediaKind.MOVIE, "Kids", size = 1, rating = "PG", genres = family)

    @Before fun setUp() = fixture.freshDatabase()

    @After fun tearDown() {
        if (::model.isInitialized) model.viewModelScope.cancel()
        fixture.stop()
    }

    private fun idle(times: Int = 1) = repeat(times) {
        shadowOf(Looper.getMainLooper()).idle()
        Thread.sleep(5)
    }

    private fun await(label: String, seconds: Long = 20, ready: () -> Boolean): Boolean {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
        while (!ready()) {
            if (System.nanoTime() > deadline) {
                check(seconds < 20) { "$label: ${model.state.value::class.simpleName}" }
                return false
            }
            idle()
        }
        return true
    }

    private fun open(saved: List<CatalogEntry>, live: List<CatalogEntry>) {
        ReflectionHelpers.callInstanceMethod<Unit>(
            fixture, "saveHomeNetworkSession", ReflectionHelpers.ClassParameter.from(List::class.java, saved),
        )
        ReflectionHelpers.setField(fixture, "live", CatalogManifest(if (saved == live) "v1" else "v2", live))
        model = ReflectionHelpers.callInstanceMethod(fixture, "viewModel", ReflectionHelpers.ClassParameter.from(String::class.java, ""))
        await("the library never opened") { model.state.value is UiState.Catalog }
    }

    private fun connect() = ReflectionHelpers.getField<CountDownLatch>(fixture, "serverGate").countDown()

    /** Stops what plays, then goes Back to the library. Live data still on its way gets time to arrive. */
    private fun libraryAfterStopping(): List<String> {
        model.stopPlayback()
        model.backFromArtistAlbums()
        model.backFromArtistShelf()
        model.backFromShowSeasons()
        model.backFromShowShelf()
        fun titles() = (model.state.value as UiState.Catalog).entries.map { it.entry.title }
        await("the blocked film stayed", seconds = 5) { "Adult" !in titles() }
        return titles()
    }

    @Test
    fun `rules tightened again reach the library behind music whose artist page was closed`() {
        fun song(title: String, artist: String, genre: String) = CatalogEntry(
            title, "fp-$title", MediaKind.TRACK, title, size = 1, artist = artist, album = "Album", trackNumber = 1,
            genres = listOf(genre),
        )
        val library = listOf(adult, kids, song("Loud Song", "Loud", "Rock"), song("Calm Song", "Calm", "Family"))
        open(library, library)
        connect()
        // From the full music grid, then on to another artist by shuffling all songs.
        model.openArtistShelf()
        model.openArtistAlbums((model.state.value as UiState.ArtistShelf).artists.first { it.artist == "Loud" })
        model.play((model.state.value as UiState.ArtistAlbums).artist.albums.single().tracks.single())
        await("the first song never played") { model.state.value is UiState.Player }
        repeat(2) { model.toggleShuffle() }
        model.playNext()
        await("the second song never played") { (model.state.value as? UiState.Player)?.title == "Calm Song" }
        model.minimizePlayback()
        model.backFromArtistAlbums()
        model.backFromArtistShelf()
        model.backToDashboard()
        model.openSettings()

        model.enableKidMode("1234", MediaKind.entries.toSet(), family.toSet(), null, null)
        await("Kid Mode never came on") { model.kidModeSettings.value != null }
        model.updateKidModeRules(MediaKind.entries.toSet(), family.toSet(), "PG", null)
        await("the rating limit never counted") { model.kidModeSettings.value?.maxMovieRating == "PG" }
        assertEquals("Calm Song", model.minimizedPlayer.value?.title)

        model.restoreMinimizedPlayback()
        assertEquals(setOf("Calm Song", "Kids"), libraryAfterStopping().toSet())
    }

    @Test
    fun `a corrected rating reaches the library behind an episode whose show page was closed`() {
        fun episodes(show: String) = (1..2).map {
            CatalogEntry(
                "e$it", "fp-e$it", MediaKind.EPISODE, "Episode $it", size = 1, showTitle = show, season = 1, episode = it,
                rating = "TV-PG", genres = family,
            )
        }
        runBlocking {
            AndroidKidModeStore(ApplicationProvider.getApplicationContext())
                .enable("1234", MediaKind.entries.toSet(), null, "PG", "TV-PG")
        }
        // The server has since named the show properly and corrected the film's rating.
        open(listOf(adult.copy(rating = "PG"), kids) + episodes("Old Name"), listOf(adult, kids) + episodes("New Name"))
        model.openShowShelf()
        model.openShowSeasons(CatalogGrouping.browsableShows((model.state.value as UiState.ShowShelf).catalog.entries).single())
        val answer = CountDownLatch(1)
        ReflectionHelpers.setField(fixture, "playGate", answer)
        model.play((model.state.value as UiState.ShowSeasons).show.seasons.single().episodes.first())
        connect()
        // The library arrives while the episode is still starting.
        await("the show page stayed", seconds = 5) {
            (model.state.value as? UiState.PreparingPlayback)?.previous !is UiState.ShowSeasons
        }
        answer.countDown()
        await("the episode never played") { model.state.value is UiState.Player }

        assertEquals(setOf("Kids", "Episode 1", "Episode 2"), libraryAfterStopping().toSet())
    }
}
