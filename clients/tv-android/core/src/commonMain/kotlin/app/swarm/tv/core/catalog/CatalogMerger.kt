/**
 * Merges the catalog manifests of every server this device uses into one
 * library: the same [app.swarm.tv.core.peer.CatalogEntry.fingerprint] on two servers
 * collapses into a single [MergedEntry] with multiple sources, per
 * `docs/PROTOCOL.md`'s catalog-identity section. STUN never sees any of
 * this — manifests are fetched peer-to-peer, so merging happens entirely
 * client-side.
 */
package app.swarm.tv.core.catalog

import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.MediaKind

fun CatalogEntry.displayTitle(): String = when (kind) {
    MediaKind.EPISODE -> episodeTitle?.takeIf { it.isNotBlank() } ?: title
    else -> scrapedTitle?.takeIf { it.isNotBlank() } ?: title
}

data class MergedEntry(
    val fingerprint: String,
    /** Server ids holding this fingerprint, sorted for determinism. */
    val sources: List<String>,
    /**
     * The richest [CatalogEntry] seen for this fingerprint — see
     * [CatalogMerger]. This is for display and for identifying the item in the
     * UI; anything asked of a particular server must use [copyOn] instead,
     * because an entry key is only meaningful to the server that issued it.
     */
    val entry: CatalogEntry,
    /**
     * Each server's own copy, for the servers whose copy differs from [entry].
     * Servers are independent, so the same file usually has a different path
     * (and therefore a different entry key) on each of them.
     */
    val copies: Map<String, CatalogEntry> = emptyMap(),
    /** The server [entry] came from, so its artwork and details match it. */
    val primarySource: String = sources.firstOrNull().orEmpty(),
) {
    /** The entry as [serverId] knows it: the one to name in any request to that server. */
    fun copyOn(serverId: String): CatalogEntry = copies[serverId] ?: entry

    /**
     * The servers to try for this item, best first: ones that [isReachable]
     * before ones that aren't, and within each the one that supplied [entry]
     * first. Unreachable servers stay in the list as a last resort, since a
     * server can come back between a refresh and pressing Play.
     */
    fun sourcesByPreference(isReachable: (String) -> Boolean): List<String> =
        sources.sortedWith(
            compareBy(
                { if (isReachable(it)) 0 else 1 },
                { if (it == primarySource) 0 else 1 },
            ),
        )
}

object CatalogMerger {
    /** `serverId -> that server's current manifest`. */
    fun merge(manifestsByServer: Map<String, CatalogManifest>): List<MergedEntry> {
        val copiesByFingerprint = linkedMapOf<String, LinkedHashMap<String, CatalogEntry>>()
        val bestEntryByFingerprint = linkedMapOf<String, CatalogEntry>()
        val bestServerByFingerprint = linkedMapOf<String, String>()
        val fingerprintByServerEntryKey = mutableMapOf<Pair<String, String>, String>()

        for (serverId in manifestsByServer.keys.sorted()) {
            val manifest = manifestsByServer.getValue(serverId)
            for (entry in manifest.entries) {
                fingerprintByServerEntryKey[serverId to entry.entryKey] = entry.fingerprint
                // One server holding the same file twice is still one source.
                copiesByFingerprint.getOrPut(entry.fingerprint) { linkedMapOf() }.getOrPut(serverId) { entry }
                val existing = bestEntryByFingerprint[entry.fingerprint]
                if (existing == null || isRicher(entry, existing)) {
                    bestEntryByFingerprint[entry.fingerprint] = entry
                    bestServerByFingerprint[entry.fingerprint] = serverId
                    copiesByFingerprint.getValue(entry.fingerprint)[serverId] = entry
                }
            }
        }

        // Entry keys derive from a file's path, so two servers can give two
        // *different* files the same key. Screens identify items by key, so
        // each merged item needs its own.
        val displayKeyByFingerprint = mutableMapOf<String, String>()
        val usedKeys = hashSetOf<String>()
        for ((fingerprint, entry) in bestEntryByFingerprint) {
            // A server can list any string as a key, including one that looks
            // like a renamed one, so keep going until it is unused: a repeated
            // key crashes the screen that lists it.
            var key = entry.entryKey
            var attempt = 1
            while (!usedKeys.add(key)) {
                key = "${entry.entryKey}-$fingerprint" + if (attempt > 1) "-$attempt" else ""
                attempt++
            }
            displayKeyByFingerprint[fingerprint] = key
        }

        return bestEntryByFingerprint.entries
            .map { (fingerprint, entry) ->
                val selectedServer = bestServerByFingerprint.getValue(fingerprint)
                val parentFingerprint = entry.parentEntryKey?.let {
                    fingerprintByServerEntryKey[selectedServer to it]
                }
                val displayParentKey = parentFingerprint?.let(displayKeyByFingerprint::get) ?: entry.parentEntryKey
                val displayKey = displayKeyByFingerprint.getValue(fingerprint)
                val copies = copiesByFingerprint.getValue(fingerprint)
                MergedEntry(
                    fingerprint = fingerprint,
                    sources = copies.keys.toList(),
                    entry = if (displayKey == entry.entryKey && displayParentKey == entry.parentEntryKey) {
                        entry
                    } else {
                        entry.copy(entryKey = displayKey, parentEntryKey = displayParentKey)
                    },
                    copies = copies.filterValues { it.entryKey != displayKey || it.parentEntryKey != displayParentKey }
                        .ifEmpty { emptyMap() },
                    primarySource = selectedServer,
                )
            }
            .sortedWith(
                compareBy<MergedEntry>(
                    { it.entry.catalogSortTitle() },
                    { it.entry.displayTitle().lowercase() },
                ),
            )
    }

    /**
     * A scraped title or downloaded artwork makes one server's copy of an
     * entry more useful to display than another's — deterministic tie-break
     * (sorted server-id iteration above) when neither has an edge, so the
     * merge is reproducible given the same inputs regardless of map order.
     */
    private fun isRicher(candidate: CatalogEntry, existing: CatalogEntry): Boolean {
        fun score(e: CatalogEntry) =
            (if (e.scrapedTitle != null) 1 else 0) +
                (if (e.episodeTitle != null) 1 else 0) +
                (if (e.artworkEtag != null) 1 else 0) +
                (if (e.skipSegments.isNotEmpty()) 1 else 0)
        return score(candidate) > score(existing)
    }

    /**
     * Movies are alphabetized like a media library: a leading standalone
     * "The" does not separate a title from the rest of its series. The
     * displayed title is untouched; this value is used only for ordering.
     */
    private fun CatalogEntry.catalogSortTitle(): String {
        val title = displayTitle().trim()
        val withoutLeadingArticle = if (
            kind == MediaKind.MOVIE && title.startsWith("The ", ignoreCase = true)
        ) {
            title.substring(4).trimStart()
        } else {
            title
        }
        return withoutLeadingArticle.lowercase()
    }

}
