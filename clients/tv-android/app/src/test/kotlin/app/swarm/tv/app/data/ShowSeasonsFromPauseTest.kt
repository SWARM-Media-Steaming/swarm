package app.swarm.tv.app.data

import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.rest.SwarmSummary
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Test

/**
 * The pause screen's Seasons button opens the paused episode's show on its
 * season with that episode focused, and Back from there goes where the
 * viewer came from.
 */
class ShowSeasonsFromPauseTest {
    private fun episode(key: String, show: String, season: Int, number: Int) = MergedEntry(
        fingerprint = key,
        sources = listOf("server-a"),
        entry = CatalogEntry(
            entryKey = key,
            fingerprint = key,
            kind = MediaKind.EPISODE,
            title = key,
            size = 1,
            showTitle = show,
            season = season,
            episode = number,
        ),
    )

    private fun movie(key: String) = MergedEntry(
        fingerprint = key,
        sources = listOf("server-a"),
        entry = CatalogEntry(entryKey = key, fingerprint = key, kind = MediaKind.MOVIE, title = key, size = 1),
    )

    private val s1e1 = episode("svu-s1e1", "SVU", 1, 1)
    private val s2e3 = episode("svu-s2e3", "SVU", 2, 3)
    private val s2e4 = episode("svu-s2e4", "SVU", 2, 4)
    private val other = episode("heat-s1e1", "Heat", 1, 1)
    private val film = movie("ronin")
    private val catalog = UiState.Catalog(
        swarm = SwarmSummary(id = "swarm", name = "Home"),
        devices = emptyList(),
        entries = listOf(s1e1, s2e3, s2e4, other, film),
        loading = false,
    )

    private fun playing(entry: MergedEntry, previous: UiState) = UiState.Player(
        url = "http://127.0.0.1/stream",
        title = entry.entry.title,
        playbackMode = PlaybackMode.DIRECT,
        fingerprint = entry.fingerprint,
        resumePositionSecs = 0.0,
        positionOffsetSecs = 0.0,
        maxBitrate = 0,
        mediaDurationSecs = null,
        entry = entry,
        nextEntry = null,
        previous = previous,
        serverId = "server-a",
        sessionId = "session",
    )

    @Test
    fun `opens the paused episode's season with it focused`() {
        val target = showSeasonsTarget(playing(s2e3, catalog))!!

        assertEquals("SVU", target.show.show)
        assertEquals(2, target.selectedSeason?.season)
        assertEquals(s2e3.fingerprint, target.focusEpisodeFingerprint)
        // Played from the catalog, so Back from seasons returns there.
        assertSame(catalog, target.previous)
    }

    @Test
    fun `reuses the seasons screen the episode was played from`() {
        val shows = CatalogGrouping.browsableShows(catalog.entries)
        val svu = shows.first { it.show == "SVU" }
        val seasons = UiState.ShowSeasons(
            previous = catalog,
            catalog = catalog,
            shows = shows,
            show = svu,
            selectedSeason = svu.seasons.first { it.season == 1 },
            genreScope = "Crime",
        )

        val target = showSeasonsTarget(playing(s2e4, seasons))!!

        assertEquals(2, target.selectedSeason?.season)
        assertEquals(s2e4.fingerprint, target.focusEpisodeFingerprint)
        // Keeps its own Back target and genre scope.
        assertSame(catalog, target.previous)
        assertEquals("Crime", target.genreScope)
    }

    @Test
    fun `no button for a movie`() {
        assertNull(showSeasonsTarget(playing(film, catalog)))
    }
}
