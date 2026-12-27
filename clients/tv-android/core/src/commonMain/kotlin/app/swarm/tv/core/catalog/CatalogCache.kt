package app.swarm.tv.core.catalog

import app.swarm.tv.core.peer.CatalogManifest

/**
 * Said while a library loads with no saved copy to show meanwhile, which on a
 * slow TV with a large library takes half a minute. Roku says the same.
 */
const val FIRST_LIBRARY_LOAD = "First trip to this hive! Loading the library takes a little longer this time."

/**
 * Persistent, per-server catalog storage supplied by the platform layer.
 *
 * The core module deliberately does not know where Android stores files.
 * Keeping the cache behind this small interface also makes catalog refresh
 * policy independently testable. A cache failure is always non-fatal: the
 * network remains authoritative and callers may return null/drop writes.
 */
interface CatalogCache {
    suspend fun load(serverId: String): CatalogManifest?
    suspend fun store(serverId: String, manifest: CatalogManifest)

    /** Drops what is stored for a server this device no longer uses. */
    suspend fun remove(serverId: String) = Unit
}
