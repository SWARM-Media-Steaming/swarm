package app.swarm.tv.app.data

import app.swarm.tv.core.catalog.CatalogMerger
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.MediaKind
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class KidModeRulesTest {
    private val library = CatalogMerger.merge(
        mapOf(
            "server" to CatalogManifest(
                "v1",
                listOf(
                    entry("cartoon", MediaKind.MOVIE, "PG", "Family"),
                    entry("thriller", MediaKind.MOVIE, "R", "Thriller"),
                    entry("unrated", MediaKind.MOVIE, null, "Family"),
                    entry("sitcom", MediaKind.EPISODE, "TV-PG", "Comedy"),
                    entry("drama", MediaKind.EPISODE, "TV-MA", "Drama"),
                    entry("song", MediaKind.TRACK, null, "Pop"),
                ),
            ),
        ),
    )
    private val everything = KidModeSettings(
        enabled = true,
        pinHash = hashPin("1234", "salt"),
        pinSalt = "salt",
        allowedKinds = MediaKind.entries.toSet(),
        allowedGenres = null,
        maxMovieRating = null,
        maxTvRating = null,
    )

    @Test
    fun `only what a parent allows is left in the library`() {
        val cases = listOf(
            Triple("off", null, setOf("cartoon", "thriller", "unrated", "sitcom", "drama", "song")),
            Triple(
                "saved but switched off",
                everything.copy(enabled = false, allowedKinds = emptySet()),
                setOf("cartoon", "thriller", "unrated", "sitcom", "drama", "song"),
            ),
            Triple("one kind", everything.copy(allowedKinds = setOf(MediaKind.TRACK)), setOf("song")),
            Triple("one genre", everything.copy(allowedGenres = setOf("Family")), setOf("cartoon", "unrated")),
            Triple(
                "a rating limit also hides unrated titles",
                everything.copy(maxMovieRating = "PG-13", maxTvRating = "TV-14"),
                setOf("cartoon", "sitcom", "song"),
            ),
        )
        for ((case, settings, expected) in cases) {
            assertEquals(expected, applyKidMode(library, settings).mapTo(hashSetOf()) { it.entry.title }, case)
        }
    }

    @Test
    fun `only the parent's PIN matches`() {
        assertTrue(everything.pinMatches("1234"))
        assertFalse(everything.pinMatches("4321"))
        assertFalse(everything.pinMatches(""))
    }

    private fun entry(name: String, kind: MediaKind, rating: String?, genre: String) = CatalogEntry(
        entryKey = name.padEnd(24, '0'),
        fingerprint = "sample-fp-v1:$name",
        kind = kind,
        title = name,
        size = 1,
        genres = listOf(genre),
        rating = rating,
    )
}
