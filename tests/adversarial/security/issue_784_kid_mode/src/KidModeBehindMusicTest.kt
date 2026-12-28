package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.lifecycle.viewModelScope
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.MediaKind
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.cancel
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
 * A parent leaves music playing, turns Kid Mode on in Settings and hands over
 * the remote. Reopening the music and pressing Back leads to the library the
 * music was started from.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class KidModeBehindMusicTest {
    // As in KidModeOpenDetailTest, reflection only sets up the shared fixtures.
    private val fixture = SavedLibraryStartupTest()
    @get:Rule val compose = fixture.compose
    private lateinit var model: SwarmViewModel

    @Before fun setUp() = fixture.freshDatabase()

    @After fun tearDown() {
        if (::model.isInitialized) model.viewModelScope.cancel()
        fixture.stop()
    }

    private fun idle() {
        shadowOf(Looper.getMainLooper()).idle()
        Thread.sleep(5)
    }

    private fun await(label: String, ready: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(20)
        while (!ready()) {
            check(System.nanoTime() < deadline) { "$label: ${model.state.value::class.simpleName}" }
            idle()
        }
    }

    /** Every title the current screen and the mini player offer. */
    private fun shown(): Set<String> = listOfNotNull(model.state.value, model.minimizedPlayer.value).flatMap {
        when (it) {
            is UiState.Catalog -> it.entries.map { entry -> entry.entry.title }
            is UiState.ArtistAlbums -> it.artist.albums.flatMap { album -> album.tracks }.map { track -> track.entry.title }
            is UiState.Player -> listOf(it.entry.entry.title)
            else -> emptyList()
        }
    }.toSet()

    private fun shownAfterEnabling(kinds: Set<MediaKind>): Set<String> {
        val library = listOf(
            CatalogEntry("adult", "fp-adult", MediaKind.MOVIE, "Adult", size = 1, rating = "R"),
            CatalogEntry("family", "fp-family", MediaKind.MOVIE, "Family", size = 1, rating = "PG"),
            CatalogEntry("song", "fp-song", MediaKind.TRACK, "Song", size = 1, artist = "Artist", album = "Album", trackNumber = 1),
        )
        ReflectionHelpers.callInstanceMethod<Unit>(
            fixture, "saveHomeNetworkSession", ReflectionHelpers.ClassParameter.from(List::class.java, library),
        )
        ReflectionHelpers.setField(fixture, "live", CatalogManifest("v1", library))
        ReflectionHelpers.getField<CountDownLatch>(fixture, "serverGate").countDown()
        model = ReflectionHelpers.callInstanceMethod(fixture, "viewModel", ReflectionHelpers.ClassParameter.from(String::class.java, ""))
        await("the library never opened") { model.state.value is UiState.Catalog }
        assertEquals("before Kid Mode", setOf("Adult", "Family", "Song"), shown())

        model.play((model.state.value as UiState.Catalog).entries.first { it.entry.entryKey == "song" })
        await("the song never played") { model.state.value is UiState.Player }
        model.minimizePlayback()
        model.backFromArtistAlbums()
        model.backToDashboard()
        model.openSettings()
        assertEquals("Settings is open", true, model.state.value is UiState.Settings)
        model.enableKidMode("1234", kinds, null, "PG", null)
        await("Kid Mode never came on") { model.kidModeSettings.value != null }
        repeat(100) { idle() }

        val seen = shown().toMutableSet()
        for (press in listOf<() -> Unit>(
            model::backFromSettings, model::restoreMinimizedPlayback, model::stopPlayback, model::backFromArtistAlbums,
        )) {
            press()
            // Long enough for a correction made in the background to arrive.
            repeat(100) { idle() }
            seen += shown()
        }
        return seen
    }

    @Test
    fun `the library behind minimized music follows rules turned on meanwhile`() =
        assertEquals(emptySet<String>(), shownAfterEnabling(setOf(MediaKind.MOVIE, MediaKind.TRACK)) - setOf("Family", "Song"))

    @Test
    fun `minimized music that the new rules block is not offered any more`() =
        assertEquals(emptySet<String>(), shownAfterEnabling(setOf(MediaKind.MOVIE)) - setOf("Family"))
}
