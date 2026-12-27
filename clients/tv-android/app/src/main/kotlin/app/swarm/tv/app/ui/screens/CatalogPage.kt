/**
 * Everything [CatalogScreen] shows, worked out away from the thread that draws
 * it (#784). The screen asks for a page by describing what it wants
 * ([CatalogPageInput]) and keeps the last finished one up until the next is
 * ready.
 */
package app.swarm.tv.app.ui.screens

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.core.catalog.ArtistGroup
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.watch.WatchState
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.mapLatest
import kotlinx.coroutines.withContext

internal data class CatalogPageInput(
    val entries: List<MergedEntry>,
    val kind: KindFilter,
    val genre: String?,
    val query: String,
    val watchStates: Map<String, WatchState>,
    val watchlistKeys: Set<String>,
    /** The Kid Mode rules [entries] were filtered with. */
    val restriction: KidModeSettings?,
)

/** The part of a page that only the library and the viewer's choice of tab, category and search decide. */
internal class CatalogShelfSet(
    val categories: List<CategoryCount>,
    val movies: List<MergedEntry>,
    val shows: List<ShowGroup>,
    val artists: List<ArtistGroup>,
    val recentMovies: List<MergedEntry>,
    val recentShows: List<ShowGroup>,
    val recentArtists: List<ArtistGroup>,
    val movieGenreShelves: List<Pair<String, List<MergedEntry>>>,
    val showGenreShelves: List<Pair<String, List<ShowGroup>>>,
    val musicGenreShelves: List<Pair<String, List<ArtistGroup>>>,
    /** Every show in the library, which the quick-access rows look in. */
    val allShows: List<ShowGroup>,
)

internal class CatalogPage(
    val input: CatalogPageInput,
    val shelves: CatalogShelfSet,
    val continueWatching: List<QuickAccessItem>,
    val watchlist: List<QuickAccessItem>,
)

/**
 * Builds the page for [input]. Shelves are taken from [previous] when only
 * watch history or the Watchlist changed, so their rows stay the same objects.
 */
internal fun prepareCatalogPage(input: CatalogPageInput, previous: CatalogPage? = null): CatalogPage {
    val before = previous?.input
    if (before != null && before.entries === input.entries && before == input) return previous
    val shelves = if (
        before != null && before.entries === input.entries && before.kind == input.kind &&
        before.genre == input.genre && before.query == input.query
    ) {
        previous.shelves
    } else {
        prepareShelves(input)
    }
    // Quick-access rows use the whole library of the selected tab, not a
    // genre/search subset, and disappear while a viewer is filtering.
    val quickAccess = input.query.isBlank() && input.genre == null
    return CatalogPage(
        input = input,
        shelves = shelves,
        continueWatching = if (!quickAccess) emptyList() else {
            continueWatchingItems(input.entries, shelves.allShows, input.watchStates, input.kind)
        },
        watchlist = if (!quickAccess) emptyList() else {
            watchlistItems(input.entries, shelves.allShows, input.watchStates, input.watchlistKeys, input.kind)
        },
    )
}

private fun prepareShelves(input: CatalogPageInput): CatalogShelfSet {
    val searching = input.query.isNotBlank()
    // A search spans Movies, Shows and Music together.
    val filtered = filterCatalog(input.entries, input.kind.takeUnless { searching }, input.genre, input.query)
    val movies = moviesByRating(filtered)
    val shows = showsByRating(filtered)
    val artists = artistsByRating(filtered)
    val unfiltered = !searching && input.genre == null
    val genreRows = input.genre == null
    return CatalogShelfSet(
        categories = catalogCategories(input.entries, input.kind),
        movies = movies,
        shows = shows,
        artists = artists,
        recentMovies = if (unfiltered) recentlyAddedMovies(movies) else emptyList(),
        recentShows = if (unfiltered) recentlyAddedShows(shows) else emptyList(),
        recentArtists = if (unfiltered) recentlyAddedArtists(artists) else emptyList(),
        movieGenreShelves = if (genreRows) genreShelvesForMovies(movies) else emptyList(),
        showGenreShelves = if (genreRows) genreShelvesForShows(filtered) else emptyList(),
        musicGenreShelves = if (genreRows) genreShelvesForMusic(filtered) else emptyList(),
        allShows = CatalogGrouping.groupEpisodesByShowSeason(input.entries),
    )
}

/** Runs [transform] on [dispatcher] for the newest value only: a slow older result is dropped, never delivered late. */
@OptIn(ExperimentalCoroutinesApi::class)
internal fun <T, R> Flow<T>.mapNewest(dispatcher: CoroutineDispatcher, transform: (T) -> R): Flow<R> =
    mapLatest { value -> withContext(dispatcher) { transform(value) } }

/** The last finished page, kept across visits to the library. */
internal class CatalogPageCache(val dispatcher: CoroutineDispatcher = Dispatchers.Default) {
    var page: CatalogPage? by mutableStateOf(null)

    // A protected library can lose titles even under unchanged rules. Keep its
    // replacement ready alongside the old page until Compose sees the new catalog.
    var refreshed: CatalogPage? by mutableStateOf(null)

    fun visiblePage(wanted: CatalogPageInput): CatalogPage? {
        if (wanted.entries.isEmpty()) return null
        fun safe(candidate: CatalogPage?): Boolean {
            val input = candidate?.input ?: return false
            return input.entries.isNotEmpty() && input.restriction == wanted.restriction &&
                (wanted.restriction?.enabled != true || input.entries === wanted.entries)
        }
        return page?.takeIf(::safe) ?: refreshed?.takeIf(::safe)
    }
}
