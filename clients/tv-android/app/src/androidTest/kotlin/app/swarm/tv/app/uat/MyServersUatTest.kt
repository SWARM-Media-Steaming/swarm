package app.swarm.tv.app.uat

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import app.swarm.tv.app.ui.UatTestTags
import org.junit.Test

/**
 * Main SWARM page -> My Servers -> one server's actions -> Remove, backed out
 * of at the confirmation so the server stays.
 */
class MyServersUatTest : UatTestBase() {

    @Test
    fun testRemovingAServerAsksFirstAndCanBeBackedOutOf() {
        navigateUpUntilTag(UatTestTags.OPEN_SWARM_BUTTON)
        selectTagWithDpad(UatTestTags.OPEN_SWARM_BUTTON)
        waitForTag(UatTestTags.DASHBOARD_BROWSE_BUTTON)

        val server = navigateFocusUntilPrefix(UatTestTags.MY_SERVER_PREFIX) { pressDpadDown() }
        pressSelect()
        waitForTag(UatTestTags.LAN_SERVER_DISCONNECT_BUTTON)
        selectTagWithDpad(UatTestTags.LAN_SERVER_FORGET_BUTTON)
        waitForTag(UatTestTags.REMOVE_SERVER_CONFIRM_BUTTON)

        // Cancel has focus, so a stray press can't remove anything.
        pressSelect()
        waitForTagGone(UatTestTags.REMOVE_SERVER_CONFIRM_BUTTON)
        composeTestRule.onNodeWithTag(server).assertIsDisplayed()

        selectTagWithDpad(UatTestTags.DASHBOARD_BROWSE_BUTTON)
        waitForTag(UatTestTags.OPEN_SWARM_BUTTON, timeoutMs = 45_000)
    }
}
