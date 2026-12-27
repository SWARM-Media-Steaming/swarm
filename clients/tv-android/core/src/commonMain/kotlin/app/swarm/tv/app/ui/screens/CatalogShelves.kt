/**
 * What a Movies, Shows or Music page shows: the filter behind search and
 * categories, the order of each shelf, Continue Watching, the Watchlist and
 * the genre rows. No layout here, so every client builds its page from it.
 */
package app.swarm.tv.app.ui.screens

import app.swarm.tv.app.data.WatchlistKeys
import app.swarm.tv.core.catalog.ArtistGroup
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.watch.WatchState
import app.swarm.tv.core.watch.stateFor

/** The top-bar destinations, in display order. Movies is the landing page. A search is the only thing that spans all three. */
enum class KindFilter(val label: String) {
    MOVIES("Movies"), SHOWS("Shows"), MUSIC("Music"),
}

/** Cap on visible assets per Movies/Shows/Music row (root or genre) before a
 * "Browse All" tile takes over showing the rest — a real 10-foot remote
 * can't usefully scroll an unbounded row, and every row already has a full
 * grid destination one click away. */
const val MAX_SHELF_ITEMS = 20

/** Last-watched-wins cap on the Continue Watching row. */
private const val MAX_CONTINUE_WATCHING = 6

/** A genre sub-shelf needs at least this many distinct assets to be worth
 * its own row — fewer reads as a scraping gap, not a real category. */
private const val MIN_GENRE_SHELF_SIZE = 6

/** How many genre sub-shelves each kind (Movies/Shows/Music) shows on the
 * browse page — trimmed down from 5 (the previous cap) per live feedback
 * asking for a shorter, less repetitive scroll to reach the actual
 * Movies/Shows/Music rows. */
private const val MAX_GENRE_SHELVES = 3

enum class QuickAccessKind { MOVIE, EPISODE, SHOW }

data class QuickAccessItem(
    val key: String,
    val title: String,
    val subtitle: String,
    val representative: MergedEntry,
    val kind: QuickAccessKind,
    val progress: Float? = null,
    val updatedAt: Long = 0,
    val show: ShowGroup? = null,
)

/** Continue Watching / Watchlist follow the selected tab: Movies shows movies, Shows shows episodes and series, Music has neither. */
private fun quickAccessMatches(kind: QuickAccessKind, filter: KindFilter): Boolean = when (filter) {
    KindFilter.MOVIES -> kind == QuickAccessKind.MOVIE
    KindFilter.SHOWS -> kind == QuickAccessKind.EPISODE || kind == QuickAccessKind.SHOW
    KindFilter.MUSIC -> false
}

/** A search (`kind == null`) spans every kind; otherwise the tab's own kind. */
private fun kindMatches(entry: MergedEntry, filter: KindFilter?): Boolean = when (filter) {
    null -> true
    KindFilter.MOVIES -> entry.entry.kind == MediaKind.MOVIE && entry.entry.extraType == null
    KindFilter.SHOWS -> entry.entry.kind == MediaKind.EPISODE
    KindFilter.MUSIC -> entry.entry.kind == MediaKind.TRACK
}

fun unreachableServersMessage(names: List<String>): String? =
    names.takeIf { it.isNotEmpty() }?.let { "Can't reach ${it.distinct().joinToString(" or ")} right now." }

/** Ranks [entries]' genres by how many entries in this specific kind carry each one (descending), keeps only genres whose *grouped* asset count reaches [MIN_GENRE_SHELF_SIZE] (a scraping gap, not a real category, otherwise), takes the top [MAX_GENRE_SHELVES] of those (or fewer, if fewer qualify), and groups each genre's matching subset via [group] — [ShowGroup]/[ArtistGroup] for Shows/Music, the identity function for the already-flat Movies list. */
private fun <T> topGenreShelves(entries: List<MergedEntry>, group: (List<MergedEntry>) -> List<T>): List<Pair<String, List<T>>> =
    entries.flatMap { it.entry.genres }
        .groupingBy { it }
        .eachCount()
        .entries
        .sortedByDescending { it.value }
        // Lazy from here: genres past the last shelf shown are never grouped.
        .asSequence()
        .filter { (genre, _) -> genre.isNotBlank() }
        .map { (genre, _) -> genre to group(entries.filter { it.entry.genres.contains(genre) }) }
        .filter { (_, grouped) -> grouped.size >= MIN_GENRE_SHELF_SIZE }
        .take(MAX_GENRE_SHELVES)
        .toList()

fun WatchState.progressFraction(): Float =
    if (durationSecs <= 0.0) 0f else (positionSecs / durationSecs).coerceIn(0.0, 1.0).toFloat()

fun WatchState.percentComplete(): Int = (progressFraction() * 100).toInt()

/** Highest rated/reviewed first within each asset category — falls back to
 * `-1.0` for anything IntroDB/TMDb never scored, so unrated titles sink to
 * the end rather than interleaving with rated ones by coincidence of list
 * order. */
private fun MergedEntry.ratingScore(): Double = entry.communityRating ?: -1.0

private fun ShowGroup.ratingScore(): Double {
    val ratings = seasons.flatMap { it.episodes }.mapNotNull { it.entry.communityRating }
    return if (ratings.isEmpty()) -1.0 else ratings.average()
}

private fun ArtistGroup.ratingScore(): Double {
    val ratings = albums.flatMap { it.tracks }.mapNotNull { it.entry.communityRating }
    return if (ratings.isEmpty()) -1.0 else ratings.average()
}

fun ShowGroup.isWatched(states: Map<String, WatchState>): Boolean {
    val episodes = CatalogGrouping.previewSeasons(this).flatMap { it.episodes }
    return episodes.isNotEmpty() && episodes.all { states.stateFor(it.entry)?.watched == true }
}

/** A search looks at every name a title has; a tab or a category narrows by kind and genre. */
fun filterCatalog(entries: List<MergedEntry>, kind: KindFilter?, genre: String?, query: String): List<MergedEntry> {
    val q = query.trim().lowercase()
    return entries.filter { merged ->
        val e = merged.entry
        if (!kindMatches(merged, kind)) return@filter false
        if (genre != null && !e.genres.contains(genre)) return@filter false
        if (q.isEmpty()) return@filter true
        listOfNotNull(e.scrapedTitle, e.title, e.artist, e.album, e.showTitle).any { it.lowercase().contains(q) }
    }
}

/** The category tiles of one tab, largest first. */
fun catalogCategories(entries: List<MergedEntry>, kind: KindFilter): List<CategoryCount> {
    val scoped = entries.filter { kindMatches(it, kind) }
    return when (kind) {
        KindFilter.MOVIES -> CatalogGrouping.movies(scoped).map { it.entry.genres }
        KindFilter.SHOWS -> CatalogGrouping.groupEpisodesByShowSeason(scoped)
            .map { show -> show.seasons.flatMap { season -> season.episodes.flatMap { it.entry.genres } } }
        KindFilter.MUSIC -> CatalogGrouping.groupTracksByArtistAlbum(scoped)
            .map { artist -> artist.albums.flatMap { album -> album.tracks.flatMap { it.entry.genres } } }
    }.let(::rankCategories)
}

fun moviesByRating(entries: List<MergedEntry>): List<MergedEntry> =
    CatalogGrouping.movies(entries)
        .sortedWith(compareByDescending<MergedEntry> { it.ratingScore() }.thenBy { it.entry.displayTitle().lowercase() })

/**
 * [CatalogGrouping.browsableShows] drops groups without a real season: a
 * search can match specials, featurettes, or unnumbered episodes on their
 * own, and those must not surface as show cards ("0 seasons").
 */
fun showsByRating(entries: List<MergedEntry>): List<ShowGroup> =
    CatalogGrouping.browsableShows(entries)
        .sortedWith(compareByDescending<ShowGroup> { it.ratingScore() }.thenBy { it.show.lowercase() })

fun artistsByRating(entries: List<MergedEntry>): List<ArtistGroup> =
    CatalogGrouping.groupTracksByArtistAlbum(entries)
        .sortedWith(compareByDescending<ArtistGroup> { it.ratingScore() }.thenBy { it.artist.lowercase() })

/**
 * Started but unfinished movies and shows, last watched first. A show appears
 * once, as its most recently played episode.
 */
fun continueWatchingItems(
    entries: List<MergedEntry>,
    allShows: List<ShowGroup>,
    watchStates: Map<String, WatchState>,
    kind: KindFilter,
): List<QuickAccessItem> {
    val showByEpisode = buildMap {
        for (show in allShows) {
            for (season in show.seasons) {
                for (episode in season.episodes) put(episode.entry.fingerprint, show)
            }
        }
    }
    val inProgress = entries.mapNotNull { entry ->
        if (entry.entry.kind == MediaKind.TRACK) return@mapNotNull null
        val saved = watchStates.stateFor(entry.entry) ?: return@mapNotNull null
        if (saved.watched || saved.positionSecs <= 0.0) return@mapNotNull null
        entry to saved
    }
    val movieItems = inProgress
        .filter { it.first.entry.kind == MediaKind.MOVIE && it.first.entry.extraType == null }
        .map { (entry, saved) ->
            QuickAccessItem(
                key = "continue-movie-${entry.entry.fingerprint}",
                title = entry.entry.scrapedTitle ?: entry.entry.title,
                subtitle = "Movie • ${saved.percentComplete()}% watched",
                representative = entry,
                kind = QuickAccessKind.MOVIE,
                progress = saved.progressFraction(),
                updatedAt = saved.updatedAt,
            )
        }
    val episodeItems = inProgress
        .filter { it.first.entry.kind == MediaKind.EPISODE }
        .groupBy { (entry, _) -> showByEpisode[entry.entry.fingerprint]?.show ?: entry.entry.showTitle.orEmpty() }
        .values
        .mapNotNull { candidates -> candidates.maxByOrNull { it.second.updatedAt } }
        .map { (entry, saved) ->
            val show = showByEpisode[entry.entry.fingerprint]
            val episodeLabel = listOfNotNull(
                entry.entry.season?.let { "S$it" },
                entry.entry.episode?.let { "E$it" },
            ).joinToString(" ")
            QuickAccessItem(
                key = "continue-episode-${entry.entry.fingerprint}",
                title = show?.show ?: entry.entry.showTitle ?: entry.entry.title,
                subtitle = listOf(episodeLabel, "${saved.percentComplete()}% watched").filter { it.isNotBlank() }.joinToString(" • "),
                representative = entry,
                kind = QuickAccessKind.EPISODE,
                progress = saved.progressFraction(),
                updatedAt = saved.updatedAt,
                show = show,
            )
        }
    // Last-watched-wins: only the most recently touched titles stay on the
    // home row, so an old in-progress title doesn't linger indefinitely.
    return (movieItems + episodeItems)
        .filter { quickAccessMatches(it.kind, kind) }
        .sortedByDescending { it.updatedAt }
        .take(MAX_CONTINUE_WATCHING)
}

/** Saved movies and shows that aren't finished yet, by title. */
fun watchlistItems(
    entries: List<MergedEntry>,
    allShows: List<ShowGroup>,
    watchStates: Map<String, WatchState>,
    watchlistKeys: Set<String>,
    kind: KindFilter,
): List<QuickAccessItem> {
    val movieItems = entries
        .filter { entry ->
            entry.entry.kind == MediaKind.MOVIE &&
                entry.entry.extraType == null &&
                WatchlistKeys.movie(entry) in watchlistKeys &&
                watchStates.stateFor(entry.entry)?.watched != true
        }
        .map { entry ->
            QuickAccessItem(
                key = WatchlistKeys.movie(entry),
                title = entry.entry.scrapedTitle ?: entry.entry.title,
                subtitle = "Movie",
                representative = entry,
                kind = QuickAccessKind.MOVIE,
            )
        }
    val showItems = allShows
        .filter { show -> WatchlistKeys.show(show) in watchlistKeys && !show.isWatched(watchStates) }
        .mapNotNull { show ->
            val representative = CatalogGrouping.previewSeasons(show).firstOrNull()?.episodes?.firstOrNull()
                ?: show.seasons.firstOrNull()?.episodes?.firstOrNull()
                ?: return@mapNotNull null
            val seasons = CatalogGrouping.previewSeasons(show).size
            QuickAccessItem(
                key = WatchlistKeys.show(show),
                title = show.show,
                subtitle = "$seasons season" + if (seasons == 1) "" else "s",
                representative = representative,
                kind = QuickAccessKind.SHOW,
                show = show,
            )
        }
    return (movieItems + showItems).filter { quickAccessMatches(it.kind, kind) }.sortedBy { it.title.lowercase() }
}

/** Newest first, from the server's date-added field. Empty when an older server doesn't send it. */
fun recentlyAddedMovies(movies: List<MergedEntry>): List<MergedEntry> =
    movies.filter { it.entry.addedAtMs != null }.sortedByDescending { it.entry.addedAtMs }

fun recentlyAddedShows(shows: List<ShowGroup>): List<ShowGroup> =
    shows.mapNotNull { show ->
        val newest = show.seasons.flatMap { it.episodes }.mapNotNull { it.entry.addedAtMs }.maxOrNull()
            ?: return@mapNotNull null
        show to newest
    }.sortedByDescending { it.second }.map { it.first }

fun recentlyAddedArtists(artists: List<ArtistGroup>): List<ArtistGroup> =
    artists.mapNotNull { artist ->
        val newest = artist.albums.flatMap { it.tracks }.mapNotNull { it.entry.addedAtMs }.maxOrNull()
            ?: return@mapNotNull null
        artist to newest
    }.sortedByDescending { it.second }.map { it.first }

fun genreShelvesForMovies(movies: List<MergedEntry>): List<Pair<String, List<MergedEntry>>> = topGenreShelves(movies) { it }

fun genreShelvesForShows(entries: List<MergedEntry>): List<Pair<String, List<ShowGroup>>> =
    topGenreShelves(entries.filter { it.entry.kind == MediaKind.EPISODE }) { matching ->
        CatalogGrouping.groupEpisodesByShowSeason(matching).filter { CatalogGrouping.previewSeasons(it).isNotEmpty() }
    }

fun genreShelvesForMusic(entries: List<MergedEntry>): List<Pair<String, List<ArtistGroup>>> =
    topGenreShelves(entries.filter { it.entry.kind == MediaKind.TRACK }) { CatalogGrouping.groupTracksByArtistAlbum(it) }
