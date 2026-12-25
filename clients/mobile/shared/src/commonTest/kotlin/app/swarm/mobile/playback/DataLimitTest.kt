package app.swarm.mobile.playback

import app.swarm.mobile.AppModel
import app.swarm.mobile.data.DataSettings
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.MOBILE_DATA
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.WIFI
import app.swarm.mobile.fakes.movie
import app.swarm.tv.core.capability.CapabilityProfile
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

@OptIn(ExperimentalCoroutinesApi::class)
class DataLimitTest {
    private val platform = FakePlatform().apply { servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees")) }

    private fun CapabilityProfile.size() = Triple(maxWidth, maxHeight, maxBitrate)
    private val full = platform.device.capabilities.size()
    private val small = Triple(1280, 720, 4_000_000L)

    private fun TestScope.app(): AppModel {
        val model = AppModel(platform, backgroundScope, StandardTestDispatcher(testScheduler))
        model.saved.homeServers.value = listOf(STUDIO)
        model.enterForeground()
        runCurrent()
        return model
    }

    @Test
    fun `video on mobile data is small unless its owner asks for the original`() = runTest {
        val model = app()
        val bees = model.library.view.value.entries.single()
        listOf(
            Triple(WIFI, false, full),
            Triple(MOBILE_DATA, false, small),
            Triple(MOBILE_DATA, true, full),
        ).forEach { (network, original, expected) ->
            platform.networkState.value = network
            model.saved.data.value = DataSettings(originalOnMobileData = original)
            runCurrent()
            model.play(bees)
            runCurrent()
            assertEquals(expected, platform.servers.asked.last().size(), "$network, original: $original")
            model.video.close()
        }
        val modest = platform.device.capabilities.copy(maxWidth = 960, maxHeight = 540, maxBitrate = 2_000_000)
        assertEquals(modest, capabilitiesFor(modest, mobileData = true, originalOnMobileData = false), "a limit never raises anything")
    }

    @Test
    fun `leaving Wi-Fi during a video goes on from the same place at the smaller size`() = runTest {
        val model = app()
        model.play(model.library.view.value.entries.single())
        runCurrent()
        platform.video.reach(600_000)
        runCurrent()

        platform.networkState.value = MOBILE_DATA
        runCurrent()

        assertEquals(listOf(full, small), platform.servers.asked.map { it.size() })
        assertEquals(listOf("session-1"), platform.servers.stopped)
        assertEquals(600_000, model.video.state.value?.positionMs)
    }
}
