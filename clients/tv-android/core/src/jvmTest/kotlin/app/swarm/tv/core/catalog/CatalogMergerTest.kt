package app.swarm.tv.core.catalog

import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.MediaKind
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class CatalogMergerTest {

    private fun entry(
        entryKey: String,
        fingerprint: String,
        title: String,
        scrapedTitle: String? = null,
        artworkEtag: String? = null,
    ) = CatalogEntry(
        entryKey = entryKey,
        fingerprint = fingerprint,
        kind = MediaKind.MOVIE,
        title = title,
        size = 1000,
        scrapedTitle = scrapedTitle,
        artworkEtag = artworkEtag,
    )

    @Test
    fun `same fingerprint on two servers becomes one entry with two sources`() {
        val shared = entry("k1", fingerprint = "fp-heat", title = "Heat")
        val manifests = mapOf(
            "server-a" to CatalogManifest(thumbprint = "tp-a", entries = listOf(shared)),
            "server-b" to CatalogManifest(thumbprint = "tp-b", entries = listOf(shared.copy(entryKey = "k2"))),
        )
        val merged = CatalogMerger.merge(manifests)
        assertEquals(1, merged.size)
        assertEquals(listOf("server-a", "server-b"), merged[0].sources)
    }

    @Test
    fun `distinct fingerprints stay distinct entries`() {
        val manifests = mapOf(
            "server-a" to CatalogManifest(
                thumbprint = "tp-a",
                entries = listOf(entry("k1", "fp-heat", "Heat"), entry("k2", "fp-fargo", "Fargo")),
            ),
        )
        val merged = CatalogMerger.merge(manifests)
        assertEquals(2, merged.size)
        assertEquals(setOf("fp-heat", "fp-fargo"), merged.map { it.fingerprint }.toSet())
    }

    @Test
    fun `richer scraped copy wins the displayed entry`() {
        val bare = entry("k1", "fp-heat", "Heat.1995.mkv")
        val scraped = entry("k1", "fp-heat", "Heat.1995.mkv", scrapedTitle = "Heat", artworkEtag = "v1")
        val manifests = mapOf(
            "server-a" to CatalogManifest(thumbprint = "tp-a", entries = listOf(bare)),
            "server-b" to CatalogManifest(thumbprint = "tp-b", entries = listOf(scraped)),
        )
        val merged = CatalogMerger.merge(manifests)
        assertEquals(1, merged.size)
        assertEquals("Heat", merged[0].entry.scrapedTitle)
        // Both servers are still tracked as sources even though B's copy is
        // the one displayed — a client should still be able to play from A.
        assertEquals(setOf("server-a", "server-b"), merged[0].sources.toSet())
    }

    @Test
    fun `movie extra parent id is canonicalized across merged servers`() {
        val parentA = entry("parent-a", "fp-parent", "Movie")
        val parentB = parentA.copy(entryKey = "parent-b", scrapedTitle = "Movie")
        val extraA = entry("extra-a", "fp-extra", "Making Of", artworkEtag = "v1")
            .copy(parentEntryKey = "parent-a", extraType = "featurette", extraTitle = "Making Of")
        val extraB = extraA.copy(entryKey = "extra-b", parentEntryKey = "parent-b", artworkEtag = null)
        val merged = CatalogMerger.merge(
            mapOf(
                "server-a" to CatalogManifest("a", listOf(parentA, extraA)),
                "server-b" to CatalogManifest("b", listOf(parentB, extraB)),
            ),
        )
        val parent = merged.single { it.fingerprint == "fp-parent" }
        val extra = merged.single { it.fingerprint == "fp-extra" }
        assertEquals(parent.entry.entryKey, extra.entry.parentEntryKey)
        assertEquals(listOf(extra), CatalogGrouping.movieExtras(parent, merged))
    }

    @Test
    fun `merge is deterministic regardless of map iteration order`() {
        val a = entry("k1", "fp-1", "Alpha")
        val b = entry("k2", "fp-2", "Beta")
        val manifestsOrder1 = linkedMapOf(
            "server-z" to CatalogManifest("tp", listOf(a)),
            "server-a" to CatalogManifest("tp", listOf(b)),
        )
        val manifestsOrder2 = linkedMapOf(
            "server-a" to CatalogManifest("tp", listOf(b)),
            "server-z" to CatalogManifest("tp", listOf(a)),
        )
        assertEquals(CatalogMerger.merge(manifestsOrder1), CatalogMerger.merge(manifestsOrder2))
    }

    @Test
    fun `results are sorted by title case-insensitively`() {
        val manifests = mapOf(
            "server-a" to CatalogManifest(
                thumbprint = "tp",
                entries = listOf(entry("k1", "fp-1", "zebra"), entry("k2", "fp-2", "Apple"), entry("k3", "fp-3", "mango")),
            ),
        )
        val merged = CatalogMerger.merge(manifests)
        assertEquals(listOf("Apple", "mango", "zebra"), merged.map { it.entry.title })
    }

    @Test
    fun `movies ignore leading the when sorted by displayed title`() {
        val manifests = mapOf(
            "server-a" to CatalogManifest(
                thumbprint = "tp",
                entries = listOf(
                    entry("k1", "fp-1", "The Addams Family.mkv", scrapedTitle = "The Addams Family"),
                    entry("k2", "fp-2", "Alien.mkv", scrapedTitle = "Alien"),
                    entry("k3", "fp-3", "Addams Family Values.mkv", scrapedTitle = "Addams Family Values"),
                    entry("k4", "fp-4", "Theodore Rex.mkv", scrapedTitle = "Theodore Rex"),
                ),
            ),
        )

        val merged = CatalogMerger.merge(manifests)

        assertEquals(
            listOf("The Addams Family", "Addams Family Values", "Alien", "Theodore Rex"),
            merged.map { it.entry.scrapedTitle },
        )
    }

    @Test
    fun `each server's own key is kept for a file both hold`() {
        val onA = entry("movies-a", "fp-heat", "Heat.mkv")
        val onB = entry("films-b", "fp-heat", "Heat.mkv", scrapedTitle = "Heat")
        val merged = CatalogMerger.merge(
            mapOf(
                "server-a" to CatalogManifest("a", listOf(onA)),
                "server-b" to CatalogManifest("b", listOf(onB)),
            ),
        ).single()

        assertEquals("films-b", merged.entry.entryKey)
        assertEquals("server-b", merged.primarySource)
        assertEquals("movies-a", merged.copyOn("server-a").entryKey)
        assertEquals("films-b", merged.copyOn("server-b").entryKey)
    }

    @Test
    fun `different files that share a key on two servers stay separate items`() {
        // A key is a hash of the file's path, and two libraries are often
        // laid out alike, so this is ordinary rather than a hash collision.
        val onA = entry("same-key", "fp-a", "Heat (A's copy)")
        val onB = entry("same-key", "fp-b", "Heat (B's copy)")
        val merged = CatalogMerger.merge(
            mapOf(
                "server-a" to CatalogManifest("a", listOf(onA)),
                "server-b" to CatalogManifest("b", listOf(onB)),
            ),
        )

        assertEquals(2, merged.map { it.entry.entryKey }.toSet().size)
        assertEquals(
            setOf("server-a" to "same-key", "server-b" to "same-key"),
            merged.map { it.primarySource to it.copyOn(it.primarySource).entryKey }.toSet(),
        )
    }

    @Test
    fun `an extra follows its own movie when two servers share keys`() {
        fun library(suffix: String) = CatalogManifest(
            suffix,
            listOf(
                entry("movie", "fp-movie-$suffix", "Movie $suffix"),
                entry("extra", "fp-extra-$suffix", "Extra $suffix").copy(parentEntryKey = "movie", extraTitle = "Extra"),
            ),
        )
        val merged = CatalogMerger.merge(mapOf("server-a" to library("a"), "server-b" to library("b")))

        for (suffix in listOf("a", "b")) {
            val movie = merged.single { it.fingerprint == "fp-movie-$suffix" }
            val extra = merged.single { it.fingerprint == "fp-extra-$suffix" }
            assertEquals(movie.entry.entryKey, extra.entry.parentEntryKey)
            assertEquals("extra", extra.copyOn(extra.primarySource).entryKey)
        }
    }

    @Test
    fun `one server holding a file twice is one source`() {
        val merged = CatalogMerger.merge(
            mapOf(
                "server-a" to CatalogManifest(
                    "a",
                    listOf(entry("k1", "fp", "Heat"), entry("k2", "fp", "Heat", scrapedTitle = "Heat")),
                ),
            ),
        ).single()

        assertEquals(listOf("server-a"), merged.sources)
        assertEquals("k2", merged.copyOn("server-a").entryKey)
    }

    @Test
    fun `playback prefers a reachable server, then the one whose copy is shown`() {
        val merged = MergedEntry(
            fingerprint = "fp",
            sources = listOf("a", "b", "c"),
            entry = entry("k", "fp", "Heat"),
            primarySource = "b",
        )
        assertEquals(listOf("b", "a", "c"), merged.sourcesByPreference { true })
        assertEquals(listOf("a", "c", "b"), merged.sourcesByPreference { it != "b" })
        assertEquals(listOf("b", "a", "c"), merged.sourcesByPreference { false })
    }

    @Test
    fun `every merged item gets its own key whatever the servers list`() {
        val libraries = mapOf(
            "two files with one key" to listOf("x" to "f1", "x" to "f2"),
            "a key that looks like a renamed one" to listOf("x-f2" to "f1", "x" to "f0", "x" to "f2"),
            "the next renamed one is taken too" to listOf("x-f2-2" to "f3", "x-f2" to "f1", "x" to "f0", "x" to "f2"),
        )
        libraries.forEach { (label, listed) ->
            val entries = listed.map { (key, fingerprint) -> entry(key, fingerprint, fingerprint) }
            val merged = CatalogMerger.merge(mapOf("server-a" to CatalogManifest("v1", entries)))

            assertEquals(merged.size, merged.map { it.entry.entryKey }.toSet().size, label)
            // Requests to the server still name its own key.
            assertEquals(listed.associate { it.second to it.first }, merged.associate { it.fingerprint to it.copyOn("server-a").entryKey }, label)
        }
    }

    @Test
    fun `empty manifests produce an empty merge`() {
        assertTrue(CatalogMerger.merge(emptyMap()).isEmpty())
    }
}
