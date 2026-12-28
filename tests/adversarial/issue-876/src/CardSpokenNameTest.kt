/**
 * Regression for issue #876: taking the title from below the artwork must not stop VoiceOver
 * from reading a card's viewing details. The card code is shared with iPhone and iPad.
 */
package app.swarm.mobile.android

import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import kotlin.test.assertTrue
import org.junit.Test

class CardSpokenNameTest : ScreenTest() {
    @Test
    fun `VoiceOver still reads a card's title and viewing details`() {
        platform.servers.libraries[STUDIO.certFingerprint] = listOf(movie("Bees"), movie("Wasps"))
        platform.nearby.value = listOf(STUDIO)
        val model = start()
        model.saved.homeServers.value = listOf(STUDIO)
        model.refresh()
        screen.waitForIdle()
        fun entry(title: String) = model.library.view.value.entry("movie-$title")!!
        model.library.toggleWatchlist(entry("Bees"))
        model.library.savePosition(entry("Wasps"), positionSecs = 2_700.0, durationSecs = 5_400.0)
        screen.waitForIdle()

        val cases = listOf(
            Triple("Watchlist", "Bees", "Movie"),
            Triple("Continue Watching", "Wasps", "Movie • 50% watched"),
        )
        val missed = cases.mapNotNull { (shelf, title, details) ->
            val card = screen.onNode(hasClickAction() and hasText(details)).fetchSemanticsNode().config
            // What Compose 1.9.3 gives UIKit as the accessibility label (accessibilityLabel() in
            // SemanticConfigurationUtils.kt): a content description replaces the element's text.
            val spoken = card.getOrNull(SemanticsProperties.ContentDescription)?.joinToString("\n")
                ?: card.getOrNull(SemanticsProperties.Text)?.joinToString("\n") { it.text }
            "$shelf: \"$spoken\"".takeUnless { spoken.orEmpty().let { title in it && details in it } }
        }
        assertTrue(missed.isEmpty(), "VoiceOver on iPhone no longer reads the title and viewing details: $missed")
    }
}
