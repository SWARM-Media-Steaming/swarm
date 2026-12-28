package app.swarm.tv.app

import android.app.Application
import android.net.ConnectivityManager
import android.os.Looper
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.AndroidCatalogCache
import app.swarm.tv.app.data.AndroidClientNotificationStore
import app.swarm.tv.app.data.AndroidConnectionStore
import app.swarm.tv.app.data.AndroidDisconnectedServerStore
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.AndroidLanConnectionStore
import app.swarm.tv.app.data.AndroidLikedEntriesStore
import app.swarm.tv.app.data.AndroidWatchStateStore
import app.swarm.tv.app.data.AndroidWatchlistStore
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.ServerCode
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.components.WhileInFront
import app.swarm.tv.app.ui.screens.SwarmDashboardScreen
import app.swarm.tv.core.token.InMemoryTokenStore
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowNetwork
import org.robolectric.util.ReflectionHelpers
import java.security.KeyPairGenerator
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import java.util.concurrent.atomic.AtomicInteger

/**
 * Issue #769: the demo button is how a reviewer with no server gets in, so one
 * failed check must not hide it. The real view model asks a local stand-in for
 * the SWARM service, shown on the real setup screen.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class DemoButtonTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val requests = AtomicInteger()

    /** How many checks fail before the service answers. */
    @Volatile private var failures = 2
    @Volatile private var available = true

    private val service = MockWebServer().apply {
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val fails = requests.incrementAndGet() <= failures
                return MockResponse().setResponseCode(if (fails) 500 else 200)
                    .setBody("""{"available":$available}""")
            }
        }
        start()
    }

    @After
    fun stop() = service.shutdown()

    private fun idle(millis: Long) {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(millis))
        compose.mainClock.advanceTimeBy(millis)
        compose.waitForIdle()
    }

    private fun await(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 20_000_000_000L
        while (!condition()) {
            check(System.nanoTime() < deadline) { what }
            idle(100)
            Thread.sleep(5)
        }
    }

    /** No more requests, however long the app is left. */
    private fun assertQuiet(label: String) {
        repeat(20) { idle(100); Thread.sleep(10) } // anything already sent arrives
        val before = requests.get()
        repeat(10) { idle(60_000); Thread.sleep(10) }
        assertEquals(label, before, requests.get())
    }

    private fun viewModel(): SwarmViewModel {
        val certificate = CertificateFactory.getInstance("X.509").generateCertificate(
            """
            -----BEGIN CERTIFICATE-----
            MIIBGjCBwgIJAMA7AJCfOZyTMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCnN3YXJt
            LXRlc3QwIBcNMjYxMjI0MTYxMjEyWhgPMjEyNjExMzAxNjEyMTJaMBUxEzARBgNV
            BAMMCnN3YXJtLXRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASVZnL9nJgP
            tdogoeESalEQ4u6QbDwqj96jcxzPcq8KuzoZW3lkv27Gv9wU6L+8yuh0+e+etbtT
            3tJAFkHJCBWLMAoGCCqGSM49BAMCA0cAMEQCIHygbAqwNidHWUFLpVg8kAudBL5W
            0vTCQKnyqyM1S+eYAiBov3i+CmXtH4UXxwLCnlF2oxRfYsQZiqImTzrcLO9lYA==
            -----END CERTIFICATE-----
            """.trimIndent().byteInputStream(),
        ) as X509Certificate
        val viewModel = SwarmViewModel(
            InMemoryTokenStore(), "machine", "ab".repeat(32), certificate,
            KeyPairGenerator.getInstance("EC").generateKeyPair().private,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), service.url("/").toString(), { "" },
        )
        await("the app never finished starting") { viewModel.state.value is UiState.Dashboard }
        return viewModel
    }

    private fun show(viewModel: SwarmViewModel, code: () -> ServerCode? = { null }) = compose.setContent {
        val state by viewModel.state.collectAsState()
        val dashboard = state as? UiState.Dashboard ?: return@setContent
        WhileInFront(
            needed = dashboard.connectionSetup && !dashboard.demoAvailable,
            work = viewModel::watchDemoAvailability,
        )
        SwarmDashboardScreen(
            connectionSetup = dashboard.connectionSetup, devices = emptyList(), lanServers = emptyList(),
            pairedLanServers = emptyList(), pairedLanFingerprints = emptySet(),
            disconnectedServerFingerprints = emptySet(), unreachableServerFingerprints = emptySet(),
            lanPairingBusy = false, lanPairingActivation = null, lanError = null, manualLanServer = null,
            deviceName = "TV", serverCode = code(), onBrowseCatalog = {}, onOpenSettings = {}, onShowServerCode = {},
            onConnectLan = { _, _ -> }, onStartLanPairing = { _, _ -> }, onCancelLanPairing = {},
            onFetchManualServer = {}, onClearManualServer = {}, onDisconnectServer = {}, onReconnectServer = {},
            onRemoveServer = {}, onBackToBrowse = {},
            onTryDemo = ({}).takeIf { dashboard.demoAvailable },
        )
    }

    private fun press(code: Int) {
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
        }
        compose.waitForIdle()
    }

    private fun offered() = compose.onAllNodesWithText("Try the demo server").fetchSemanticsNodes().isNotEmpty()

    @Test
    fun `the button appears after failed checks without moving focus, and the checks stop`() {
        show(viewModel())
        compose.onNodeWithTag(UatTestTags.DASHBOARD_SETTINGS_BUTTON).assertIsFocused()
        // As far as the remote goes: it must stop short of the hidden
        // button, or the next Select would start the demo once it appears.
        repeat(4) { press(KeyEvent.KEYCODE_DPAD_DOWN) }
        repeat(2) { press(KeyEvent.KEYCODE_DPAD_RIGHT) }
        compose.onNodeWithTag(UatTestTags.MANUAL_ENTRY_BUTTON).assertIsFocused()
        assertTrue(!offered())

        await("the demo button never appeared") { offered() }

        assertEquals(3, requests.get())
        compose.onNodeWithTag(UatTestTags.MANUAL_ENTRY_BUTTON).assertIsFocused()
        press(KeyEvent.KEYCODE_DPAD_RIGHT)
        compose.onNodeWithTag(UatTestTags.DASHBOARD_DEMO_BUTTON).assertIsFocused()
        assertQuiet("found")
    }

    @Test
    fun `an address is asked for only without a code, and never taken from under the highlight`() {
        available = false
        var code by mutableStateOf(ServerCode("12345678"))
        show(viewModel()) { code }
        fun offered() = compose.onAllNodesWithTag(UatTestTags.MANUAL_ENTRY_BUTTON).fetchSemanticsNodes().isNotEmpty()
        assertTrue(!offered())

        code = ServerCode(unavailable = true)
        compose.waitForIdle()
        press(KeyEvent.KEYCODE_DPAD_DOWN)
        code = ServerCode("87654321")
        compose.waitForIdle()
        compose.onNodeWithTag(UatTestTags.MANUAL_ENTRY_BUTTON).assertIsFocused()

        press(KeyEvent.KEYCODE_DPAD_UP)
        compose.onNodeWithTag(UatTestTags.DASHBOARD_SETTINGS_BUTTON).assertIsFocused()
        assertTrue(!offered())
    }

    @Test
    fun `checks go on while unavailable, start at once on return, and stop when the screen or setup goes`() {
        failures = 0
        available = false
        val viewModel = viewModel()
        show(viewModel)
        val state = ReflectionHelpers.getField<MutableStateFlow<UiState>>(viewModel, "_state")
        await("it gave up") { requests.get() >= 4 }
        assertTrue(!offered())

        compose.activityRule.scenario.moveToState(Lifecycle.State.STARTED)
        assertQuiet("behind another window")
        var before = requests.get()
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        await("no check on return") { requests.get() > before }

        // Back on the longest wait, the network returning asks straight away.
        repeat(6) { idle(30_000); Thread.sleep(20) }
        val connectivity = shadowOf(application.getSystemService(ConnectivityManager::class.java))
        before = requests.get()
        compose.runOnUiThread {
            connectivity.networkCallbacks.toList().forEach {
                it.onLost(ShadowNetwork.newInstance(1))
                it.onAvailable(ShadowNetwork.newInstance(1))
            }
        }
        val asked = System.nanoTime() + 5_000_000_000L
        while (requests.get() == before && System.nanoTime() < asked) { idle(1); Thread.sleep(5) }
        assertTrue("no check when the network came back", requests.get() > before)

        val setup = state.value as UiState.Dashboard
        compose.runOnUiThread { state.value = UiState.Settings("TV") }
        assertQuiet("screen left")
        compose.runOnUiThread { state.value = setup.copy(connectionSetup = false) }
        assertQuiet("a server was added")
    }
}
