/** The library as the screens show it, worked out once per change and off the main thread. */
package app.swarm.mobile.library

import app.swarm.tv.app.data.artistsForBrowseAll
import app.swarm.tv.app.data.moviesForBrowseAll
import app.swarm.tv.app.data.showsForBrowseAll
import app.swarm.tv.app.ui.screens.CategoryCount
import app.swarm.tv.app.ui.screens.KindFilter
import app.swarm.tv.app.ui.screens.QuickAccessItem
import app.swarm.tv.app.ui.screens.artistsByRating
import app.swarm.tv.app.ui.screens.browseAllSortKey
import app.swarm.tv.app.ui.screens.catalogCategories
import app.swarm.tv.app.ui.screens.continueWatchingItems
import app.swarm.tv.app.ui.screens.filterCatalog
import app.swarm.tv.app.ui.screens.genreShelvesForMovies
import app.swarm.tv.app.ui.screens.genreShelvesForMusic
import app.swarm.tv.app.ui.screens.genreShelvesForShows
import app.swarm.tv.app.ui.screens.moviesByRating
import app.swarm.tv.app.ui.screens.recentlyAddedArtists
import app.swarm.tv.app.ui.screens.recentlyAddedMovies
import app.swarm.tv.app.ui.screens.recentlyAddedShows
import app.swarm.tv.app.ui.screens.showsByRating
import app.swarm.tv.app.ui.screens.watchlistItems
import app.swarm.tv.core.catalog.ArtistGroup
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.watch.WatchState

/** One card, whatever kind of thing it stands for. */
sealed interface Card {
    val key: String
    val title: String

    /** The entry whose artwork stands for it. */
    val art: MergedEntry

    data class Movie(val entry: MergedEntry) : Card {
        override val key get() = entry.fingerprint
        override val title get() = entry.entry.displayTitle()
        override val art get() = entry
    }

    data class Show(val show: ShowGroup) : Card {
        override val key get() = "show:${show.show}"
        override val title get() = show.show
        override val art get() = show.seasons.first().episodes.first()
    }

    data class Artist(val artist: ArtistGroup) : Card {
        override val key get() = "artist:${artist.artist}"
        override val title get() = artist.artist
        override val art get() = artist.albums.first().tracks.first()
    }
}

data class Shelf(val title: String, val cards: List<Card>, /** Null for a shelf with nothing more to browse. */ val browse: BrowseAll?)

/** A full grid: everything of one kind, or one genre of it. */
data class BrowseAll(val kind: KindFilter, val genre: String?) {
    val title: String get() = genre ?: kind.label
}

class LibraryView(val entries: List<MergedEntry>) {
    val shows: List<ShowGroup> = CatalogGrouping.browsableShows(entries)
    val artists: List<ArtistGroup> = CatalogGrouping.groupTracksByArtistAlbum(entries)
    val categories: Map<KindFilter, List<CategoryCount>> = KindFilter.entries.associateWith { catalogCategories(entries, it) }
    val shelves: Map<KindFilter, List<Shelf>> = KindFilter.entries.associateWith { shelvesOf(it, entries) }
    val genres: List<String> = entries.flatMap { it.entry.genres }.distinct().sortedWith(String.CASE_INSENSITIVE_ORDER)
    private val byFingerprint = entries.associateBy { it.fingerprint }

    fun entry(fingerprint: String): MergedEntry? = byFingerprint[fingerprint]
    fun show(name: String): ShowGroup? = shows.firstOrNull { it.show == name }
    fun showOf(episode: MergedEntry): ShowGroup? =
        shows.firstOrNull { show -> show.seasons.any { season -> season.episodes.any { it.fingerprint == episode.fingerprint } } }
    fun artist(name: String): ArtistGroup? = artists.firstOrNull { it.artist == name }

    fun search(query: String): List<Shelf> {
        if (query.isBlank()) return emptyList()
        val found = filterCatalog(entries, kind = null, genre = null, query = query)
        return listOf(
            Shelf("Movies", moviesByRating(found).map(Card::Movie), null),
            Shelf("Shows", showsByRating(found).map(Card::Show), null),
            Shelf("Music", artistsByRating(found).map(Card::Artist), null),
        ).filter { it.cards.isNotEmpty() }
    }

    fun browse(page: BrowseAll): List<Card> = when (page.kind) {
        KindFilter.MOVIES -> (page.genre?.let { moviesForBrowseAll(entries, it) } ?: CatalogGrouping.movies(entries)).map(Card::Movie)
        KindFilter.SHOWS -> (page.genre?.let { showsForBrowseAll(entries, it) } ?: shows).map(Card::Show)
        KindFilter.MUSIC -> (page.genre?.let { artistsForBrowseAll(entries, it) } ?: artists).map(Card::Artist)
    }.sortedBy { browseAllSortKey(it.title) }

    companion object {
        val EMPTY = LibraryView(emptyList())

        private fun shelvesOf(kind: KindFilter, entries: List<MergedEntry>): List<Shelf> {
            val (recent, top, genres) = when (kind) {
                KindFilter.MOVIES -> {
                    val movies = moviesByRating(filterCatalog(entries, kind, null, ""))
                    Triple(
                        recentlyAddedMovies(movies).map(Card::Movie),
                        movies.map(Card::Movie),
                        genreShelvesForMovies(movies).map { (genre, items) -> genre to items.map(Card::Movie) },
                    )
                }
                KindFilter.SHOWS -> {
                    val shows = showsByRating(entries)
                    Triple(
                        recentlyAddedShows(shows).map(Card::Show),
                        shows.map(Card::Show),
                        genreShelvesForShows(entries).map { (genre, items) -> genre to items.map(Card::Show) },
                    )
                }
                KindFilter.MUSIC -> {
                    val artists = artistsByRating(entries)
                    Triple(
                        recentlyAddedArtists(artists).map(Card::Artist),
                        artists.map(Card::Artist),
                        genreShelvesForMusic(entries).map { (genre, items) -> genre to items.map(Card::Artist) },
                    )
                }
            }
            val all = BrowseAll(kind, genre = null)
            return buildList {
                add(Shelf("Recently Added", recent, all))
                add(Shelf("Top Rated", top, all))
                genres.forEach { (genre, cards) -> add(Shelf(genre, cards, BrowseAll(kind, genre))) }
            }.filter { it.cards.isNotEmpty() }
        }
    }
}

/** The rows that follow what this device's viewer does. */
data class QuickAccess(
    val continueWatching: Map<KindFilter, List<QuickAccessItem>> = emptyMap(),
    val watchlist: Map<KindFilter, List<QuickAccessItem>> = emptyMap(),
) {
    companion object {
        fun of(view: LibraryView, watchStates: Map<String, WatchState>, watchlist: Set<String>) = QuickAccess(
            KindFilter.entries.associateWith { continueWatchingItems(view.entries, view.shows, watchStates, it) },
            KindFilter.entries.associateWith { watchlistItems(view.entries, view.shows, watchStates, watchlist, it) },
        )
    }
}
