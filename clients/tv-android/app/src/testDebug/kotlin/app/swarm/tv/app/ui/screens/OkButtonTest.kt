package app.swarm.tv.app.ui.screens

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.view.KeyEvent
import android.view.View
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.swarm.tv.app.data.ServerCode
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.SeasonGroup
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.peer.BuzzChoice
import app.swarm.tv.core.peer.BuzzResponse
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import kotlinx.coroutines.awaitCancellation
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Each screen opens with a button selected and highlighted, so OK works and shows what it will do. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class OkButtonTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val pressed = mutableListOf<String>()

    @Test
    fun `ok answers each Buzz question and starts the pick`() {
        var response by mutableStateOf<BuzzResponse?>(null)
        var loading by mutableStateOf(true)
        compose.setContent {
            BuzzScreen(response, loading, error = null, onChoice = { pressed += it }, onAction = { pressed += it }, onBack = {})
        }

        listOf(
            buzz("How should I pick tonight?", choices = listOf("find", "surprise")),
            buzz("What kind of night is this?", choices = listOf("funny", "weird")),
            buzz("Try this one.", actions = listOf("play", "another")),
        ).forEach { next ->
            loading = true
            compose.waitForIdle()
            response = next
            loading = false
            compose.waitForIdle()
            pressOk()
        }

        assertEquals(listOf("find", "funny", "play"), pressed)
    }

    @Test
    fun `ok works on every screen that Android could select a button on first`() {
        var screen by mutableStateOf("starting up")
        compose.setContent {
            when (screen) {
                "demo" -> DemoConnectionScreen(error = null, onBack = { pressed += "demo" })
                "resume" -> PreparingPlaybackScreen(
                    title = "Movie", artworkUrl = null, startPaused = true, resumeRequested = false, ready = true,
                    onResume = { pressed += "resume" }, onCancel = {},
                )
                "first screen" -> SwarmDashboardScreen(
                    connectionSetup = true, devices = emptyList(), lanServers = emptyList(),
                    pairedLanServers = emptyList(), pairedLanFingerprints = emptySet(),
                    disconnectedServerFingerprints = emptySet(), unreachableServerFingerprints = emptySet(),
                    lanPairingBusy = false, lanPairingActivation = null, lanError = null, manualLanServer = null,
                    deviceName = "TV", serverCode = ServerCode("12345678"), onBrowseCatalog = {},
                    onOpenSettings = { pressed += "first screen" }, onShowServerCode = { awaitCancellation() },
                    onConnectLan = { _, _ -> }, onStartLanPairing = { _, _ -> }, onCancelLanPairing = {},
                    onFetchManualServer = {}, onClearManualServer = {}, onDisconnectServer = {},
                    onReconnectServer = {}, onRemoveServer = {}, onBackToBrowse = {},
                )
                "show" -> SeasonScreen(
                    show = show, seasonArtworkUrl = { null }, episodeArtworkUrl = { null }, onPlayEpisode = {},
                    onBack = {}, selectedSeason = null, onSelectSeason = { if (it != null) pressed += "show" },
                    isWatchlisted = false, onToggleWatchlist = { pressed += "watchlist" },
                )
            }
        }

        val screens = listOf("demo", "resume", "first screen", "show", "demo", "first screen", "show")
        screens.forEach {
            screen = it
            compose.waitForIdle()
            pressOk()
        }

        assertEquals(screens, pressed)
    }

    private val show = ShowGroup("Show", listOf(SeasonGroup(1, listOf(MergedEntry(
        fingerprint = "episode", sources = listOf("server"),
        entry = CatalogEntry("episode", "episode", MediaKind.EPISODE, "Episode", size = 1, season = 1, episode = 1),
    )))))

    private fun buzz(text: String, choices: List<String> = emptyList(), actions: List<String> = emptyList()) =
        BuzzResponse("session", "question", text, choices = choices.map { BuzzChoice(it, it) }, actions = actions)

    private fun pressOk() {
        assertTrue("the selected button is highlighted", isSelectionHighlighted())
        compose.runOnUiThread {
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DPAD_CENTER))
            compose.activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_DPAD_CENTER))
        }
        compose.waitForIdle()
    }

    private fun isSelectionHighlighted(): Boolean {
        val button = compose.onNode(isFocused()).fetchSemanticsNode().boundsInRoot
        val window = compose.activity.window.decorView
        val drawn = Bitmap.createBitmap(window.width, window.height, Bitmap.Config.ARGB_8888)
        compose.runOnUiThread { window.draw(Canvas(drawn)) }
        // A button is filled and a row is framed, so look from the left edge to where the label starts.
        return (0..24).any { drawn.getPixel(button.left.toInt() + it, button.center.y.toInt()) == SwarmAccent.toArgb() }
    }

    /** Tests start as if on a touch screen, where Android never selects anything by itself. */
    @Before
    fun useARemote() {
        compose.runOnUiThread {
            val root = View::class.java.getMethod("getViewRootImpl").invoke(compose.activity.window.decorView)!!
            root.javaClass.getDeclaredMethod("ensureTouchModeLocally", Boolean::class.java)
                .apply { isAccessible = true }
                .invoke(root, false)
        }
    }
}
