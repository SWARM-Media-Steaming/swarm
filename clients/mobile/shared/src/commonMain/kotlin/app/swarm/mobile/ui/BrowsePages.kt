/** Movies, Shows and Music, their full grids, and search. */
package app.swarm.mobile.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.swarm.mobile.AppModel
import app.swarm.mobile.Page
import app.swarm.mobile.Tab
import app.swarm.mobile.connect.onThisNetwork
import app.swarm.mobile.library.ArtKind
import app.swarm.mobile.library.BrowseAll
import app.swarm.mobile.library.Card
import app.swarm.mobile.library.Shelf
import app.swarm.mobile.resources.Res
import app.swarm.mobile.resources.mascot
import app.swarm.tv.app.ui.screens.MAX_SHELF_ITEMS
import app.swarm.tv.app.ui.screens.QuickAccessItem
import app.swarm.tv.app.ui.screens.QuickAccessKind
import app.swarm.tv.core.catalog.FIRST_LIBRARY_LOAD
import app.swarm.tv.core.connect.REMOTE_PLAYBACK_MAY_FAIL
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.jetbrains.compose.resources.painterResource

private const val STILL_SHAPE = 16f / 9f

private fun Card.shape() = if (this is Card.Artist) 1f else 2f / 3f

@Composable
fun TabPage(model: AppModel, tab: Tab, wide: Boolean) {
    val kind = tab.kind ?: return
    val view by model.library.view.collectAsState()
    val quick by model.library.quickAccess.collectAsState()
    val loading by model.library.loading.collectAsState()
    val firstLoad by model.library.firstLoad.collectAsState()
    val problems by model.servers.problems.collectAsState()
    val remoteMayFail by model.remoteMayFail.collectAsState()
    val servers by model.servers.usable.collectAsState()
    val cardWidth = if (wide) 150.dp else 116.dp
    val shelves = view.shelves.getValue(kind)
    LazyColumn(
        Modifier.fillMaxSize(),
        contentPadding = PaddingValues(vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        item("top") { TabTop(tab.label, loading) }
        if (problems.isNotEmpty() && !loading) {
            item("problems") { ServerProblems(model, problems) }
        } else if (remoteMayFail && servers.any { !it.onThisNetwork }) {
            item("remote") { Banner(REMOTE_PLAYBACK_MAY_FAIL, Modifier.padding(horizontal = PAGE_PADDING)) }
        }
        val categories = view.categories.getValue(kind)
        if (categories.isNotEmpty()) {
            item("categories") {
                LazyRow(contentPadding = PaddingValues(horizontal = PAGE_PADDING), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(categories, key = { it.genre }) { category ->
                        Chip(category.genre, selected = false, { model.navigator.open(Page.Grid(BrowseAll(kind, category.genre))) })
                    }
                }
            }
        }
        quickShelf(model, "Continue Watching", quick.continueWatching[kind].orEmpty(), cardWidth)
        quickShelf(model, "Watchlist", quick.watchlist[kind].orEmpty(), cardWidth)
        // A genre comes from the owner's files and may be called the same as one of the app's own shelves.
        items(shelves, key = { shelf -> shelf.browse?.genre?.let { "genre:$it" } ?: "shelf:${shelf.title}" }) { shelf ->
            ShelfRow(model, shelf, cardWidth)
        }
        if (shelves.isEmpty()) {
            item("empty") {
                val what = tab.label.lowercase()
                Column(Modifier.fillMaxWidth().padding(32.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    if (loading) Waiting(if (firstLoad) FIRST_LIBRARY_LOAD else "Getting your $what…") else Text("No $what in the library yet.", color = Swarm.Muted)
                }
            }
        }
    }
}

@Composable
private fun TabTop(title: String, loading: Boolean) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = PAGE_PADDING),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(painterResource(Res.drawable.mascot), contentDescription = null, Modifier.size(40.dp))
        Heading(title, Modifier.weight(1f))
        if (loading) {
            CircularProgressIndicator(
                Modifier.size(22.dp).semantics { contentDescription = "Updating the library" },
                color = Swarm.Accent,
                strokeWidth = 2.dp,
            )
        }
    }
}

/** Every server that can't be used and why, in one place, with a way to try again. */
@Composable
fun ServerProblems(model: AppModel, problems: List<String>, modifier: Modifier = Modifier) {
    Banner(problems.joinToString("\n"), modifier.padding(horizontal = PAGE_PADDING), Swarm.Error) {
        SwarmButton("Try again", model::refresh)
        SwarmButton("My Servers", { model.navigator.switchTo(Tab.SETTINGS) }, quiet = true)
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.quickShelf(
    model: AppModel,
    title: String,
    items: List<QuickAccessItem>,
    cardWidth: Dp,
) {
    if (items.isEmpty()) return
    item(title) {
        ShelfFrame(title, onBrowse = null) {
            items(items, key = { it.key }) { item ->
                val started = item.progress != null
                MediaCard(
                    item.title,
                    if (started) model.library.artwork(item.representative, ArtKind.STILL) else model.library.poster(item.representative),
                    onClick = {
                        val show = item.show
                        when {
                            started -> model.play(item.representative)
                            item.kind == QuickAccessKind.MOVIE || show == null -> model.open(Card.Movie(item.representative))
                            else -> model.open(Card.Show(show))
                        }
                    },
                    Modifier.width(if (started) cardWidth * 1.6f else cardWidth),
                    subtitle = item.subtitle,
                    progress = item.progress,
                    shape = if (started) STILL_SHAPE else 2f / 3f,
                )
            }
        }
    }
}

@Composable
private fun ShelfRow(model: AppModel, shelf: Shelf, cardWidth: Dp) {
    val browse = shelf.browse?.let { { model.navigator.open(Page.Grid(it)) } }
    ShelfFrame(shelf.title, browse) {
        items(shelf.cards.take(MAX_SHELF_ITEMS), key = { it.key }) { card ->
            CardTile(model, card, Modifier.width(cardWidth))
        }
        if (browse != null && shelf.cards.size > MAX_SHELF_ITEMS) {
            item("all") { SwarmButton("Browse All", browse, Modifier.width(cardWidth), quiet = true) }
        }
    }
}

@Composable
private fun ShelfFrame(title: String, onBrowse: (() -> Unit)?, cards: androidx.compose.foundation.lazy.LazyListScope.() -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.padding(start = PAGE_PADDING, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Heading(title, Modifier.weight(1f))
            if (onBrowse != null) TextButton(onBrowse) { Text("Browse All") }
        }
        LazyRow(
            contentPadding = PaddingValues(horizontal = PAGE_PADDING),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            content = cards,
        )
    }
}

@Composable
private fun CardTile(model: AppModel, card: Card, modifier: Modifier = Modifier) {
    MediaCard(card.title, model.library.poster(card.art), { model.open(card) }, modifier, shape = card.shape())
}

private fun columns(wide: Boolean) = GridCells.Adaptive(if (wide) 140.dp else 100.dp)

@Composable
fun GridPage(model: AppModel, browse: BrowseAll, wide: Boolean) {
    val view by model.library.view.collectAsState()
    val cards = remember(view, browse) { view.browse(browse) }
    Column {
        PageBar(browse.title, { model.back() })
        LazyVerticalGrid(
            columns(wide),
            Modifier.fillMaxSize(),
            contentPadding = PaddingValues(PAGE_PADDING),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            items(cards, key = { it.key }) { CardTile(model, it) }
        }
    }
}

@Composable
fun SearchPage(model: AppModel, wide: Boolean) {
    val view by model.library.view.collectAsState()
    var query by rememberSaveable { mutableStateOf("") }
    val results by produceState<List<Shelf>?>(null, view, query) {
        value = withContext(Dispatchers.Default) { view.search(query) }
    }
    val keyboard = LocalSoftwareKeyboardController.current
    LazyVerticalGrid(
        columns(wide),
        Modifier.fillMaxSize(),
        contentPadding = PaddingValues(PAGE_PADDING),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        item("field", span = { GridItemSpan(maxLineSpan) }) {
            OutlinedTextField(
                query,
                { query = it },
                Modifier.fillMaxWidth(),
                label = { Text("Search movies, shows and music") },
                leadingIcon = { Icon(Icons.Search, contentDescription = null) },
                trailingIcon = { if (query.isNotEmpty()) IconAction(Icons.Close, "Clear search", { query = "" }) },
                singleLine = true,
                shape = RoundedCornerShape(12.dp),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { keyboard?.hide() }),
            )
        }
        val shelves = results.orEmpty()
        shelves.forEach { shelf ->
            item("title:${shelf.title}", span = { GridItemSpan(maxLineSpan) }) { Heading(shelf.title) }
            items(shelf.cards, key = { it.key }) { CardTile(model, it) }
        }
        if (results != null && shelves.isEmpty() && query.isNotBlank()) {
            item("nothing", span = { GridItemSpan(maxLineSpan) }) {
                Text("Nothing matches \u201c${query.trim()}\u201d.", color = Swarm.Muted)
            }
        }
    }
}
