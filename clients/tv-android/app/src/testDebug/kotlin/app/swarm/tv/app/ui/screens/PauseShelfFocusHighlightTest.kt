package app.swarm.tv.app.ui.screens

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.view.KeyEvent
import android.view.View
import androidx.compose.runtime.currentComposer
import androidx.compose.runtime.reflect.asComposableMethod
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performKeyPress
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import kotlin.math.abs

/**
 * Issue #497: the "More like this" card in focus must be visibly highlighted.
 * Draws the real pause screen at 1080p and drives it with D-pad keys, so no
 * Fire TV is needed.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class PauseShelfFocusHighlightTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var view: View

    private fun movie(id: String) = MergedEntry(
        fingerprint = id,
        sources = listOf("server"),
        entry = CatalogEntry(entryKey = id, fingerprint = id, kind = MediaKind.MOVIE, title = "Movie $id", size = 1),
    )

    /** The pause screen is private to PlayerScreen.kt; compose it as tooling previews do. */
    private fun showPauseScreen() {
        val overlay = Class.forName("app.swarm.tv.app.ui.screens.PlayerScreenKt")
            .declaredMethods.single { it.name == "PauseOverlay" }
            .apply { isAccessible = true }
            .asComposableMethod()!!
        val noArtwork: (MergedEntry) -> String? = { null }
        val none: () -> Unit = {}
        val ignore: (Any?) -> Unit = {}
        val ignoreTwo: (Any?, Any?) -> Unit = { _, _ -> }
        compose.setContent {
            view = LocalView.current
            overlay.invoke(
                currentComposer, null,
                movie("paused"), listOf(movie("a"), movie("b"), movie("c")), noArtwork,
                emptyList<TrackChoice>(), emptyList<TrackChoice>(), 0, "", ignore,
                false, 60_000L, 600_000L, null, ignoreTwo,
                none, none, ignore, ignore, ignore, ignoreTwo, null,
            )
        }
        compose.waitForIdle()
    }

    private fun press(keyCode: Int) {
        for (action in listOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP)) {
            compose.onRoot().performKeyPress(androidx.compose.ui.input.key.KeyEvent(KeyEvent(action, keyCode)))
        }
        compose.waitForIdle()
    }

    /** Which recommendation cards show an accent highlight ring around the poster. */
    private fun highlightedCards(): List<Int> {
        val isCard = hasClickAction() and SemanticsMatcher.keyIsDefined(SemanticsProperties.Focused)
        val cards = compose.onAllNodes(isCard, useUnmergedTree = false).fetchSemanticsNodes()
            .map { it.boundsInRoot }
            .filter { it.height > it.width * 1.2f }
            .sortedBy { it.left }
        assertEquals("recommendation cards on the pause screen", 3, cards.size)

        val screen = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
        compose.runOnUiThread { view.draw(Canvas(screen)) }
        val accent = SwarmAccent.toArgb()
        fun isAccent(pixel: Int) = listOf(16, 8, 0).all { abs((pixel shr it and 0xff) - (accent shr it and 0xff)) <= 60 }

        return cards.indices.filter { index ->
            val card = cards[index]
            // Outside: room for the focused card's lift and border. Inside: the
            // poster art is left out so its colours never count.
            var count = 0
            for (y in (card.top.toInt() - 34).coerceAtLeast(0) until (card.bottom.toInt() + 34).coerceAtMost(screen.height)) {
                for (x in (card.left.toInt() - 34).coerceAtLeast(0) until (card.right.toInt() + 34).coerceAtMost(screen.width)) {
                    val inPoster = x >= card.left + 10 && x < card.right - 10 && y >= card.top + 10 && y < card.bottom - 10
                    if (!inPoster && isAccent(screen.getPixel(x, y))) count++
                }
            }
            count >= 1500
        }
    }

    @Test
    fun theFocusedRecommendationIsHighlightedAndTheHighlightFollowsTheDpad() {
        showPauseScreen()
        assertEquals("nothing is highlighted while Resume has focus", emptyList<Int>(), highlightedCards())

        // Resume -> picker row -> its left end -> "More like this".
        press(KeyEvent.KEYCODE_DPAD_DOWN)
        repeat(4) { press(KeyEvent.KEYCODE_DPAD_LEFT) }
        press(KeyEvent.KEYCODE_DPAD_DOWN)
        assertEquals("after Down into the shelf", listOf(0), highlightedCards())

        press(KeyEvent.KEYCODE_DPAD_RIGHT)
        assertEquals("after Right", listOf(1), highlightedCards())
    }
}
