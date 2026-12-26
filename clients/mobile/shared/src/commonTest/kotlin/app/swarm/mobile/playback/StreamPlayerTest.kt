package app.swarm.mobile.playback

import app.swarm.mobile.AppModel
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.platform.PlayerEvent
import kotlin.test.Test
import kotlin.test.assertContains
import kotlin.test.assertEquals
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

@OptIn(ExperimentalCoroutinesApi::class)
class StreamPlayerTest {
    @Test
    fun `a player that gave up on a silent server names it and can try again`() = runTest {
        val platform = FakePlatform().apply { servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees")) }
        val model = AppModel(platform, backgroundScope, StandardTestDispatcher(testScheduler))
        model.saved.homeServers.value = listOf(STUDIO)
        model.refresh()
        runCurrent()
        model.play(model.library.view.value.entry("movie-Bees")!!)
        runCurrent()

        platform.video.events.tryEmit(PlayerEvent.ServerLost("session-1", "quiet", gaveUp = true))
        runCurrent()
        assertContains(model.video.state.value?.error.orEmpty(), STUDIO.name)
        assertEquals(listOf("session-1"), platform.servers.stopped)

        model.video.retry()
        runCurrent()
        assertEquals("session-2", model.video.state.value?.session?.id)
    }
}
