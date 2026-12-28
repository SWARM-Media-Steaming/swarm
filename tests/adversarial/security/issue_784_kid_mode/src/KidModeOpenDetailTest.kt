package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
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

/** #784: "A title that Kid Mode blocks is never shown, even for a moment." */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class KidModeOpenDetailTest {
    // Reuse the startup test's local media server and saved library. Reflection
    // only sets up its private fixtures. All navigation uses the real view model.
    private val fixture = SavedLibraryStartupTest()
    @get:Rule val compose = fixture.compose
    private lateinit var model: SwarmViewModel

    @Before fun setUp() = fixture.freshDatabase()

    @After fun tearDown() {
        if (::model.isInitialized) model.viewModelScope.cancel()
        fixture.stop()
    }

    private fun await(label: String, ready: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(20)
        while (!ready()) {
            check(System.nanoTime() < deadline) { label }
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(5)
        }
    }

    @Test
    fun `an open detail cannot retain a title whose rating now exceeds the family limit`() {
        val family = CatalogEntry("family", "fp-family", MediaKind.MOVIE, "Family", size = 1, rating = "PG")
        val movie = CatalogEntry("movie", "fp-movie", MediaKind.MOVIE, "Film", size = 1, rating = "PG")
        val original = listOf(family, movie)
        ReflectionHelpers.callInstanceMethod<Unit>(
            fixture, "saveHomeNetworkSession",
            ReflectionHelpers.ClassParameter.from(List::class.java, original),
        )
        runBlocking {
            AndroidKidModeStore(ApplicationProvider.getApplicationContext())
                .enable("1234", setOf(MediaKind.MOVIE), null, "PG", null)
        }
        model = ReflectionHelpers.callInstanceMethod(fixture, "viewModel", ReflectionHelpers.ClassParameter.from(String::class.java, ""))
        await("Saved library did not open") { model.state.value is UiState.Catalog }
        val saved = (model.state.value as UiState.Catalog).entries
        assertEquals(original.map { it.fingerprint }.toSet(), saved.map { it.fingerprint }.toSet())

        val corrected = listOf(family, movie.copy(rating = "R"))
        ReflectionHelpers.setField(fixture, "live", CatalogManifest("v2", corrected))
        model.openMovieDetail(saved.single { it.fingerprint == movie.fingerprint })
        ReflectionHelpers.getField<CountDownLatch>(fixture, "serverGate").countDown()
        await("Corrected library did not reach the open screen") {
            when (val current = model.state.value) {
                is UiState.MovieDetail -> (current.previous as UiState.Catalog).entries.size == 1
                is UiState.Catalog -> current.entries.size == 1
                else -> false
            }
        }
        val openMovie = (model.state.value as? UiState.MovieDetail)?.entry?.fingerprint
        model.backFromMovieDetail()
        val remaining = (model.state.value as UiState.Catalog).entries.map { it.fingerprint }
        assertEquals(listOf(family.fingerprint), remaining)
        assertEquals("Movie detail still offers the blocked film", null, openMovie)
    }
}
