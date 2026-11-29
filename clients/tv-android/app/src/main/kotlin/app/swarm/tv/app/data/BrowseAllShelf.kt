/**
 * Titles and catalog-refresh filtering for the "Browse All" full grids (#353).
 * The originating Movies/Shows/Music or genre-sub-shelf name is the page
 * title; a live catalog delta must rebuild the same subset, not the whole
 * kind, or a genre grid would silently widen while still labeled Action.
 */
package app.swarm.tv.app.data

import app.swarm.tv.core.catalog.ArtistGroup
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.ShowGroup

internal const val BROWSE_ALL_MOVIES_TITLE = "Top Rated"
internal const val BROWSE_ALL_SHOWS_TITLE = "Top Rated"
internal const val BROWSE_ALL_MUSIC_TITLE = "Top Rated"

/**
 * Narrows a catalog to the genre that originated a nested browse screen.
 * Playback uses the same membership rule as Browse All so skip, autoplay,
 * shuffle, and previous cannot escape a genre-scoped artist or show screen.
 */
internal fun entriesForGenreScope(entries: List<MergedEntry>, genreScope: String?): List<MergedEntry> =
    genreScope?.takeIf { it.isNotBlank() }?.let { scope ->
        entries.filter { it.entry.genres.contains(scope) }
    } ?: entries

/**
 * Rebuild a genre-scoped Browse All grid. [title] is the clicked shelf's
 * genre name, which may spell the same as a kind name ("Movies"/"Shows"/
 * "Music") or the top-level "Top Rated" heading — those strings are not
 * reserved, so membership is always the genre match, never "the whole kind."
 */
internal fun moviesForBrowseAll(entries: List<MergedEntry>, title: String): List<MergedEntry> =
    if (title.isBlank()) emptyList()
    else CatalogGrouping.movies(entries.filter { it.entry.genres.contains(title) })

internal fun showsForBrowseAll(entries: List<MergedEntry>, title: String): List<ShowGroup> =
    if (title.isBlank()) emptyList()
    else CatalogGrouping.groupEpisodesByShowSeason(entries.filter { it.entry.genres.contains(title) })
        // Keep catalog-delta rebuilds consistent with the genre shelf: groups
        // without a numbered preview season are extras, not browseable shows.
        .filter { CatalogGrouping.previewSeasons(it).isNotEmpty() }

internal fun artistsForBrowseAll(entries: List<MergedEntry>, title: String): List<ArtistGroup> =
    if (title.isBlank()) emptyList()
    else CatalogGrouping.groupTracksByArtistAlbum(entries.filter { it.entry.genres.contains(title) })
