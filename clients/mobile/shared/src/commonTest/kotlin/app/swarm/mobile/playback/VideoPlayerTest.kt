package app.swarm.mobile.playback

import app.swarm.mobile.AppModel
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.platform.PlayerEvent
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

@OptIn(ExperimentalCoroutinesApi::class)
class VideoPlayerTest {
    @Test
    fun `closing a video keeps the place or that it was finished even when its length is unknown`() = runTest {
        data class Case(val label: String, val durationSecs: Double?, val finished: Boolean, val resumeSecs: Long)
        listOf(
            Case("known length, left part way", 5_400.0, finished = false, resumeSecs = 600),
            Case("unknown length, left part way", null, finished = false, resumeSecs = 600),
            Case("unknown length, played to the end", null, finished = true, resumeSecs = 0),
        ).forEach { case ->
            val platform = FakePlatform()
            platform.servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees").copy(durationSecs = case.durationSecs))
            val model = AppModel(platform, backgroundScope, StandardTestDispatcher(testScheduler))
            model.saved.homeServers.value = listOf(STUDIO)
            model.enterForeground()
            runCurrent()
            val bees = model.library.view.value.entries.single()

            model.play(bees)
            runCurrent()
            platform.video.reach(600_000)
            runCurrent()
            if (case.finished) {
                platform.video.events.tryEmit(PlayerEvent.Ended("session-1"))
                runCurrent()
            }
            model.video.close()
            model.play(bees)
            runCurrent()

            assertEquals(case.resumeSecs, platform.servers.startedAtSecs.last(), case.label)
        }
    }
}
