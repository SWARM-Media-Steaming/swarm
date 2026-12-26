package app.swarm.tv.app.ui.screens

import android.app.Application
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.semantics.SemanticsProperties
import app.swarm.tv.app.ui.UatTestTags
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Issue #769: Settings, About, driven by remote keys alone. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class AboutSettingsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    private fun exists(tag: String) = compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()

    private fun scrolled(): Float = compose.onNodeWithTag(UatTestTags.ABOUT_READER).fetchSemanticsNode()
        .config[SemanticsProperties.VerticalScrollAxisRange].value()

    @Test
    fun `the About tab opens both credit lists, scrolls them and closes them`() {
        var left = 0
        compose.setContent {
            SwarmSettingsScreen(
                baseUrl = "https://example", deviceName = "TV", busy = false, errorMessage = null,
                onUpdateBaseUrl = {}, onUpdateDeviceName = {}, onBack = { left++ }, kidModeSettings = null,
                availableGenres = emptyList(), onEnableKidMode = { _, _, _, _, _ -> },
                onUpdateKidModeRules = { _, _, _, _ -> }, onDisableKidMode = {}, notifications = emptyList(),
                onDismissNotification = {}, onRefreshNotifications = {}, testingModeAvailable = false,
                testingMode = null, onEnableTestingMode = {}, onDisableTestingMode = {},
            )
        }
        compose.waitForIdle()

        repeat(3) { press(KeyEvent.KEYCODE_DPAD_RIGHT) }
        compose.onNodeWithTag(UatTestTags.ABOUT_TAB_BUTTON).assertIsFocused()
        press(KeyEvent.KEYCODE_DPAD_CENTER)
        listOf("swarm-media.tv/privacy/", "support@swarm-media.tv", "github.com/SWARM-Media-Steaming/swarm").forEach {
            compose.onNode(hasText(it, substring = true)).assertExists()
        }

        press(KeyEvent.KEYCODE_DPAD_DOWN)
        val buttons = listOf(
            UatTestTags.ABOUT_LICENCES_BUTTON to "androidx.media3:media3-session",
            UatTestTags.ABOUT_DEMO_CREDITS_BUTTON to "Big Buck Bunny",
        )
        // Down from the last tab may land on either button; start from the left one.
        press(KeyEvent.KEYCODE_DPAD_LEFT)
        buttons.forEachIndexed { index, (button, expected) ->
            if (index > 0) press(KeyEvent.KEYCODE_DPAD_RIGHT)
            compose.onNodeWithTag(button).assertIsFocused()
            press(KeyEvent.KEYCODE_DPAD_CENTER)
            compose.waitUntil(20_000) {
                compose.onNodeWithTag(UatTestTags.ABOUT_READER).fetchSemanticsNode().children.isNotEmpty()
            }
            compose.onNodeWithTag(UatTestTags.ABOUT_READER).assertIsFocused()
            if (index == 0) {
                // The list is long; search it for the library this change added.
                var found = false
                repeat(80) {
                    found = found || compose.onAllNodes(hasText(expected, substring = true))
                        .fetchSemanticsNodes().isNotEmpty()
                    if (!found) press(KeyEvent.KEYCODE_DPAD_DOWN)
                }
                assertTrue(expected, found)
            } else {
                compose.onNode(hasText(expected, substring = true)).assertExists()
            }
            val before = scrolled()
            press(KeyEvent.KEYCODE_DPAD_DOWN)
            assertTrue("did not scroll", scrolled() > before)

            press(KeyEvent.KEYCODE_BACK)
            assertTrue(!exists(UatTestTags.ABOUT_READER))
            compose.onNodeWithTag(button).assertIsFocused()
        }
        assertEquals(0, left)
        press(KeyEvent.KEYCODE_BACK)
        assertEquals(1, left)
    }
}
