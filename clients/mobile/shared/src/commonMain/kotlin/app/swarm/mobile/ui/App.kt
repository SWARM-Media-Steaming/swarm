/** The frame around every page: navigation, the mini player and notices. */
package app.swarm.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.NavigationRailItemDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import app.swarm.mobile.AppModel
import app.swarm.mobile.Page
import app.swarm.mobile.Tab
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map

/** From this width on, a tablet or a phone on its side: navigation moves to the edge and cards grow. */
private val WIDE = 600.dp

private const val MAX_TAB_TEXT_SCALE = 1.3f

@Composable
fun SwarmApp(model: AppModel) {
    SwarmTheme {
        Backdrop(Modifier.fillMaxSize()) {
            val watching by remember { model.video.state.map { it != null }.distinctUntilChanged() }
                .collectAsState(model.video.state.value != null)
            val places = rememberSaveableStateHolder()
            if (watching) VideoScreen(model) else Shell(model, places)
            NoticeHost(
                model.notices,
                Modifier.align(Alignment.TopCenter).windowInsetsPadding(WindowInsets.safeDrawing).padding(12.dp),
            )
        }
    }
}

@Composable
private fun Shell(model: AppModel, places: SaveableStateHolder) {
    val none by model.servers.none.collectAsState()
    val pages by model.navigator.pages.collectAsState()
    val page = pages.last()
    ForgetClosedPages(pages, places)
    when {
        none -> Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) { AddServerPage(model, first = true) }
        page == Page.NowPlaying -> NowPlayingPage(model)
        else -> BoxWithConstraints(Modifier.fillMaxSize()) {
            val wide = maxWidth >= WIDE
            val typing = WindowInsets.ime.getBottom(LocalDensity.current) > 0
            val tab = (pages.first() as? Page.Root)?.tab
            Row {
                if (wide) SideNavigation(tab, model.navigator::switchTo)
                Column(Modifier.weight(1f)) {
                    // What isn't covered by the bars around it has to keep clear of the screen's edges itself.
                    val edges = WindowInsetsSides.Top + if (wide) WindowInsetsSides.End else WindowInsetsSides.Horizontal
                    val keepClear = if (typing || wide) edges + WindowInsetsSides.Bottom else edges
                    Column(Modifier.weight(1f).windowInsetsPadding(WindowInsets.safeDrawing.only(keepClear))) {
                        Box(Modifier.weight(1f)) {
                            places.SaveableStateProvider(page.toString()) { PageContent(model, page, wide) }
                        }
                        if (!typing) MiniPlayer(model)
                    }
                    if (!wide && !typing) BottomNavigation(tab, model.navigator::switchTo)
                }
            }
        }
    }
}

/** A page left open further down keeps its scroll position; one that was closed starts over. */
@Composable
private fun ForgetClosedPages(pages: List<Page>, places: SaveableStateHolder) {
    val open = remember { mutableSetOf<String>() }
    LaunchedEffect(pages) {
        val now = pages.map(Page::toString).toSet()
        (open - now).forEach(places::removeState)
        open.clear()
        open.addAll(now)
    }
}

@Composable
private fun PageContent(model: AppModel, page: Page, wide: Boolean) {
    when (page) {
        is Page.Root -> when (page.tab) {
            Tab.SEARCH -> SearchPage(model, wide)
            Tab.SETTINGS -> SettingsPage(model)
            else -> TabPage(model, page.tab, wide)
        }
        is Page.Grid -> GridPage(model, page.browse, wide)
        is Page.Movie -> MoviePage(model, page.fingerprint, wide)
        is Page.Show -> ShowPage(model, page.name, wide)
        is Page.Artist -> ArtistPage(model, page.name)
        Page.AddServer -> AddServerPage(model, first = false)
        Page.KidMode -> KidModePage(model)
        Page.Problems -> ProblemsPage(model)
        Page.NowPlaying -> NowPlayingPage(model)
    }
}

private val Tab.icon: ImageVector
    get() = when (this) {
        Tab.MOVIES -> Icons.Movies
        Tab.SHOWS -> Icons.Shows
        Tab.MUSIC -> Icons.Music
        Tab.SEARCH -> Icons.Search
        Tab.SETTINGS -> Icons.Settings
    }

/** Five names share the width of a phone, so they grow with the text size only as far as "Settings" still fits. */
@Composable
private fun TabLabel(tab: Tab) {
    val density = LocalDensity.current
    CompositionLocalProvider(LocalDensity provides Density(density.density, density.fontScale.coerceAtMost(MAX_TAB_TEXT_SCALE))) {
        Text(tab.label, maxLines = 1)
    }
}

@Composable
private fun BottomNavigation(current: Tab?, onSwitch: (Tab) -> Unit) {
    NavigationBar(containerColor = Swarm.Surface) {
        Tab.entries.forEach { tab ->
            NavigationBarItem(
                selected = tab == current,
                onClick = { onSwitch(tab) },
                icon = { Icon(tab.icon, contentDescription = null) },
                label = { TabLabel(tab) },
                colors = NavigationBarItemDefaults.colors(
                    selectedIconColor = Swarm.OnAccent,
                    selectedTextColor = Swarm.Accent,
                    indicatorColor = Swarm.Accent,
                    unselectedIconColor = Swarm.Muted,
                    unselectedTextColor = Swarm.Muted,
                ),
            )
        }
    }
}

@Composable
private fun SideNavigation(current: Tab?, onSwitch: (Tab) -> Unit) {
    Column(
        Modifier.fillMaxHeight().background(Swarm.Surface)
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Start + WindowInsetsSides.Vertical))
            .verticalScroll(rememberScrollState()),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Tab.entries.forEach { tab ->
            NavigationRailItem(
                selected = tab == current,
                onClick = { onSwitch(tab) },
                icon = { Icon(tab.icon, contentDescription = null) },
                label = { TabLabel(tab) },
                colors = NavigationRailItemDefaults.colors(
                    selectedIconColor = Swarm.OnAccent,
                    selectedTextColor = Swarm.Accent,
                    indicatorColor = Swarm.Accent,
                    unselectedIconColor = Swarm.Muted,
                    unselectedTextColor = Swarm.Muted,
                ),
            )
        }
    }
}
