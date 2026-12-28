package app.swarm.tv.app

import android.app.Application
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import app.swarm.tv.app.data.ServerCode
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.SwarmDashboardScreen
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Issue #769: "The button appearing must not move the remote's focus or shift
 * what the viewer is about to press." and "keep hiding the button as today".
 * While hidden, the button must not take the remote's focus, or the next Select
 * starts the demo as soon as it appears.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class HiddenDemoButtonTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    @Test
    fun `the remote cannot rest on the demo button until it is shown, and can reach it then`() {
        var offered by mutableStateOf(false)
        var started = 0
        compose.setContent {
            SwarmDashboardScreen(
                connectionSetup = true, devices = emptyList(), lanServers = emptyList(),
                pairedLanServers = emptyList(), pairedLanFingerprints = emptySet(),
                disconnectedServerFingerprints = emptySet(), unreachableServerFingerprints = emptySet(),
                lanPairingBusy = false, lanPairingActivation = null, lanError = null, manualLanServer = null,
                deviceName = "TV", serverCode = ServerCode("12345678"), onBrowseCatalog = {}, onOpenSettings = {}, onShowServerCode = {},
                onConnectLan = { _, _ -> }, onStartLanPairing = { _, _ -> }, onCancelLanPairing = {},
                onFetchManualServer = {}, onClearManualServer = {}, onDisconnectServer = {}, onReconnectServer = {},
                onRemoveServer = {}, onBackToBrowse = {},
                onTryDemo = ({ started++; Unit }).takeIf { offered },
            )
        }
        compose.waitForIdle()
        compose.onNodeWithTag(UatTestTags.DASHBOARD_SETTINGS_BUTTON).assertIsFocused()

        // As far down as the remote goes while there is no demo.
        repeat(4) { press(KeyEvent.KEYCODE_DPAD_DOWN) }
        compose.runOnUiThread { offered = true }
        compose.waitForIdle()
        compose.onNodeWithTag(UatTestTags.DASHBOARD_DEMO_BUTTON).assertIsNotFocused()

        repeat(4) { press(KeyEvent.KEYCODE_DPAD_DOWN) }
        compose.onNodeWithTag(UatTestTags.DASHBOARD_DEMO_BUTTON).assertIsFocused()
        press(KeyEvent.KEYCODE_DPAD_CENTER)
        assertEquals(1, started)
    }
}
