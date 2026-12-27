package app.swarm.tv.app.ui.screens

import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class CatalogPageTest {
    private fun entry(
        key: String, kind: MediaKind, rating: Double?, genres: List<String>,
        show: String? = null, artist: String? = null,
    ) = MergedEntry(
        key, listOf("server"),
        CatalogEntry(
            key, key, kind, key, size = 1, genres = genres, communityRating = rating, showTitle = show,
            season = 1.takeIf { show != null }, episode = 1.takeIf { show != null }, artist = artist,
            album = "Album".takeIf { artist != null }, trackNumber = 1.takeIf { artist != null },
        ),
    )

    // Four genres, so only the three most common get a row; six titles make a row.
    private fun genres(index: Int) = buildList {
        add("Drama")
        if (index < 8) add("Action")
        if (index < 7) add("Comedy")
        if (index < 6) add("Western")
    }

    private val library = (0 until 9).flatMap { i ->
        listOf(
            entry("movie$i", MediaKind.MOVIE, i.toDouble(), genres(i)),
            entry("episode$i", MediaKind.EPISODE, i.toDouble(), genres(i), show = "show$i"),
            entry("track$i", MediaKind.TRACK, i.toDouble(), genres(i), artist = "artist$i"),
        )
    } + entry("extra3", MediaKind.EPISODE, 10.0, genres(0), show = "specials3").let {
        // Only a special, so never a show: not on the tab, in a category, a genre row or a search.
        it.copy(entry = it.entry.copy(season = 0))
    }

    private fun page(kind: KindFilter, genre: String? = null, query: String = "") =
        prepareCatalogPage(CatalogPageInput(library, kind, genre, query, emptyMap(), emptySet(), null)).shelves

    private fun CatalogShelfSet.titles() =
        Triple(movies.map { it.entry.title }, shows.map { it.show }, artists.map { it.artist })

    private fun CatalogShelfSet.genreRows() = listOf(
        movieGenreShelves.map { it.first to it.second.size },
        showGenreShelves.map { it.first to it.second.size },
        musicGenreShelves.map { it.first to it.second.size },
    )

    /** Highest rated first. */
    private fun all(prefix: String, count: Int = 9) = (count - 1 downTo 0).map { "$prefix$it" }

    @Test
    fun `each tab, category and search shows its titles in rating order`() {
        class Case(
            val label: String, val shelves: CatalogShelfSet, val movies: List<String> = emptyList(),
            val shows: List<String> = emptyList(), val artists: List<String> = emptyList(), val genreRow: Int? = null,
        )
        listOf(
            Case("movies", page(KindFilter.MOVIES), movies = all("movie"), genreRow = 0),
            Case("shows", page(KindFilter.SHOWS), shows = all("show"), genreRow = 1),
            Case("music", page(KindFilter.MUSIC), artists = all("artist"), genreRow = 2),
            Case("movie category", page(KindFilter.MOVIES, "Western"), movies = all("movie", 6)),
            Case("show category", page(KindFilter.SHOWS, "Western"), shows = all("show", 6)),
            Case("music category", page(KindFilter.MUSIC, "Western"), artists = all("artist", 6)),
        ).forEach { case ->
            assertEquals(Triple(case.movies, case.shows, case.artists), case.shelves.titles(), case.label)
            val rows = List(3) { kind ->
                if (kind == case.genreRow) listOf("Drama" to 9, "Action" to 8, "Comedy" to 7) else emptyList()
            }
            assertEquals(rows, case.shelves.genreRows(), case.label)
        }

        // A search spans all three, whichever tab is open.
        assertEquals(
            Triple(listOf("movie3"), listOf("show3"), listOf("artist3")),
            page(KindFilter.MUSIC, query = "3").titles(),
        )
    }

    @Test
    fun `a slow older result never replaces a newer one`() = runBlocking {
        val olderStarted = CountDownLatch(1)
        val olderMayFinish = CountDownLatch(1)
        val typed = flow {
            emit("a")
            olderStarted.await(5, TimeUnit.SECONDS)
            emit("ab")
            delay(100)
            olderMayFinish.countDown()
        }
        val results = typed.mapNewest(Dispatchers.Default) { query ->
            if (query == "a") {
                olderStarted.countDown()
                olderMayFinish.await(5, TimeUnit.SECONDS)
            }
            query
        }.toList()
        assertEquals(listOf("ab"), results)
    }
}
