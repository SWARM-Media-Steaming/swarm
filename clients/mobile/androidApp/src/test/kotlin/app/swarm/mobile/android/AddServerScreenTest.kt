package app.swarm.mobile.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.swarm.mobile.fakes.CABIN
import app.swarm.mobile.fakes.DEMO
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.tv.app.data.DEMO_CONNECTION_FAILED
import app.swarm.tv.app.data.DEMO_UNAVAILABLE
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.rest.ActivationStatus
import kotlin.test.assertEquals
import org.junit.Test

class AddServerScreenTest : ScreenTest() {
    private fun sees(text: String) = screen.onNodeWithText(text).assertIsDisplayed()

    @Test
    fun `a server on this network lets the device in once its owner enters the code`() {
        platform.nearby.value = listOf(STUDIO)
        platform.servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees"))
        start()

        press("Studio Mac")
        sees("1234 5678")

        platform.pairing.status = "approved"
        pass(seconds = 2)
        sees("Studio Mac was added.")
        screen.onNodeWithText("Top Rated").assertIsDisplayed()
    }

    @Test
    fun `an expired code can be replaced and then lets the device in from anywhere`() {
        platform.service.status = ActivationStatus.EXPIRED
        platform.service.lists["cabin-list"] = listOf(CABIN)
        platform.servers.libraries[CABIN.certFingerprint] = listOf(movie("Bees"))
        val model = start()

        press("Get a code")
        sees("8765 4321")
        pass(seconds = 2)
        sees("This code expired. Try again to get a new one.")

        platform.service.status = ActivationStatus.PENDING
        press("Try again")
        platform.service.status = ActivationStatus.APPROVED
        pass(seconds = 2)
        assertEquals(listOf("Cabin"), model.servers.rows.value.map { it.name })
        sees("Top Rated")
    }

    private fun joinDemo() {
        platform.service.demoUp = true
        platform.service.lists["demo-list"] = listOf(DEMO)
        platform.servers.libraries[DEMO.certFingerprint] = listOf(movie("Big Buck Bunny"))
        start()
        press("Try the demo server")
    }

    @Test
    fun `the demo needs no code`() {
        joinDemo()
        sees("SWARM Demo was added.")
        sees("Top Rated")
    }

    /** It refuses them, so one would wait to be sent for good. */
    @Test
    fun `the demo is not sent problem reports`() {
        joinDemo()
        screen.onAllNodesWithText("Big Buck Bunny").onFirst().performClick()
        press("Report a problem")
        screen.onNodeWithText(ProblemReportCategory.entries.first().label).performClick()
        sees("The demo server doesn't take problem reports.")
        assertEquals(emptyList(), platform.servers.reports)
    }

    @Test
    fun `a demo that cannot be joined says why and leaves a way back`() {
        platform.service.demoUp = true
        start()
        listOf(
            "The demo is busy right now. Try again later." to { platform.service.joinError = StunClientError.Api(503, "demo_full", "") },
            "Too many tries. Wait a minute and try again." to { platform.service.joinError = StunClientError.Api(429, "rate_limited", "") },
            DEMO_UNAVAILABLE to { platform.service.joinError = StunClientError.Network("no route") },
            DEMO_CONNECTION_FAILED to {
                platform.service.joinError = null
                platform.service.lists["demo-list"] = listOf(DEMO)
                platform.servers.outOfReach[DEMO.certFingerprint] = ConnectionAttempt(reflectorAnswered = false)
            },
        ).forEach { (message, happens) ->
            happens()
            press("Try the demo server")
            pass(seconds = 40)
            sees(message)
            sees("Try again")
            press("Back")
        }
    }
}
