/** Where the viewer is. Pages name things by identity, so a live library update just redraws them. */
package app.swarm.mobile

import app.swarm.mobile.library.BrowseAll
import app.swarm.tv.app.ui.screens.KindFilter
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

enum class Tab(val label: String, val kind: KindFilter?) {
    MOVIES("Movies", KindFilter.MOVIES),
    SHOWS("Shows", KindFilter.SHOWS),
    MUSIC("Music", KindFilter.MUSIC),
    SEARCH("Search", null),
    SETTINGS("Settings", null),
}

sealed interface Page {
    data class Root(val tab: Tab) : Page
    data class Grid(val browse: BrowseAll) : Page
    data class Movie(val fingerprint: String) : Page
    data class Show(val name: String) : Page
    data class Artist(val name: String) : Page
    data object AddServer : Page
    data object NowPlaying : Page
    data object KidMode : Page
    data object Problems : Page
}

class Navigator {
    private val stack = MutableStateFlow<List<Page>>(listOf(Page.Root(Tab.MOVIES)))
    val pages: StateFlow<List<Page>> = stack.asStateFlow()
    val top: Page get() = stack.value.last()

    fun open(page: Page) {
        if (page != top) stack.value += page
    }

    /** Each tab starts at its root. Leaving one forgets how deep into it the viewer was. */
    fun switchTo(tab: Tab) {
        stack.value = listOf(Page.Root(tab))
    }

    /** False when there is nowhere to go back to, which leaves the app. */
    fun back(): Boolean {
        val pages = stack.value
        when {
            pages.size > 1 -> stack.value = pages.dropLast(1)
            pages.single() != Page.Root(Tab.MOVIES) -> switchTo(Tab.MOVIES)
            else -> return false
        }
        return true
    }

    fun close(page: Page) {
        stack.value = stack.value.filterNot { it == page }.ifEmpty { listOf(Page.Root(Tab.MOVIES)) }
    }
}
