package app.swarm.mobile.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import app.swarm.mobile.AppModel
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.fakes.song
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import org.junit.Test
import org.robolectric.RuntimeEnvironment

class PlaybackScreenTest : ScreenTest() {
    private fun startWithLibrary(): AppModel {
        platform.servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees"), song("Hum", 1), song("Buzz", 2))
        platform.nearby.value = listOf(STUDIO)
        return start().also {
            it.saved.homeServers.value = listOf(STUDIO)
            it.refresh()
            screen.waitForIdle()
        }
    }

    private fun startMovie(): AppModel = startWithLibrary().also {
        screen.onAllNodesWithText("Bees").onFirst().performClick()
        press("Play")
        screen.onNodeWithContentDescription("Pause").assertIsDisplayed()
    }

    @Test
    fun `turning the device does not disturb the video`() {
        val model = startMovie()
        platform.video.reach(600_000)

        RuntimeEnvironment.setQualifiers("+land")
        screen.activityRule.scenario.recreate()
        screen.waitForIdle()

        screen.onNodeWithContentDescription("Pause").assertIsDisplayed()
        assertEquals(1, platform.video.loaded.size)
        assertEquals(600_000, model.video.state.value?.positionMs)
        assertEquals(emptyList(), platform.servers.stopped)
    }

    @Test
    fun `leaving the app ends the video and keeps its place`() {
        val model = startMovie()
        platform.video.reach(600_000)
        screen.waitForIdle()

        screen.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        pass(seconds = 0)
        assertNull(model.video.state.value)
        assertEquals(listOf("session-1"), platform.servers.stopped)

        screen.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        press("Resume from 10:00")
        screen.waitForIdle()
        assertEquals(600, platform.servers.startedAtSecs.last())
    }

    @Test
    fun `music goes on in the background and is still there on return`() {
        val model = startWithLibrary()
        screen.onNodeWithText("Music").performClick()
        screen.onAllNodesWithText("The Drones").onFirst().performClick()
        press("Play album")
        screen.onNodeWithContentDescription("Pause").assertIsDisplayed()

        screen.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        pass(seconds = 0)
        assertEquals(true, model.music.state.value?.playing)
        assertEquals(emptyList(), platform.servers.stopped)

        screen.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        pressIcon("Back")
        pressIcon("Stop music")
        screen.waitForIdle()
        assertNull(model.music.state.value)
        assertEquals(listOf("session-1"), platform.servers.stopped)
    }

    @Test
    fun `a video that cannot start says why and offers to try again`() {
        val model = startWithLibrary()
        platform.servers.outOfReach[STUDIO.certFingerprint] = ConnectionAttempt()
        screen.onAllNodesWithText("Bees").onFirst().performClick()
        press("Play")
        screen.onNodeWithText(connectionFailureMessage(ConnectionFailure.SERVER_OFF, STUDIO.name)).assertIsDisplayed()

        platform.servers.outOfReach.clear()
        screen.onNodeWithText("Try again").performClick()
        screen.onNodeWithContentDescription("Pause").assertIsDisplayed()
        assertNotNull(model.video.state.value?.session)

        pressIcon("Back")
        screen.waitForIdle()
        assertEquals(listOf("session-1"), platform.servers.stopped)
    }
}
