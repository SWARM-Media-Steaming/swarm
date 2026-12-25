package app.swarm.mobile

import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.fakes.song
import app.swarm.tv.app.ui.screens.KindFilter
import app.swarm.tv.core.peer.MediaKind
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

@OptIn(ExperimentalCoroutinesApi::class)
class KidModeTest {
    private val platform = FakePlatform().apply {
        servers.libraries[STUDIO.certFingerprint] =
            listOf(movie("Bees", rating = "G"), movie("Wasps", rating = "R"), movie("Unrated"), song("Hum", 1))
    }
    private val upToPg = KidRules(allowedKinds = setOf(MediaKind.MOVIE), maxMovieRating = "PG")

    private fun TestScope.app(): AppModel {
        val model = AppModel(platform, backgroundScope, StandardTestDispatcher(testScheduler))
        model.saved.homeServers.value = listOf(STUDIO)
        model.refresh()
        runCurrent()
        return model
    }

    private fun AppModel.titles() = library.view.value.entries.map { it.entry.title }

    @Test
    fun `nothing it hides can be listed or found or go on playing`() = runTest {
        val model = app()
        model.play(model.library.view.value.entry("movie-Wasps")!!)
        runCurrent()

        model.kidMode.turnOn("2468", upToPg)
        runCurrent()

        assertEquals(listOf("Bees"), model.titles())
        assertEquals(emptyList(), model.library.view.value.search("wasps"))
        assertEquals(emptyList(), model.library.view.value.shelves.getValue(KindFilter.MUSIC))
        assertNull(model.video.state.value)
        assertEquals(listOf("session-1"), platform.servers.stopped)
    }

    @Test
    fun `only the PIN changes it and a restart does not`() = runTest {
        app().kidMode.turnOn("2468", upToPg)
        val restarted = app()

        assertFalse(restarted.kidMode.changeRules("0000", KidRules()))
        assertFalse(restarted.kidMode.turnOff("0000"))
        runCurrent()
        assertEquals(listOf("Bees"), restarted.titles())

        assertTrue(restarted.kidMode.turnOff("2468"))
        runCurrent()
        assertEquals(4, restarted.titles().size)
    }
}
