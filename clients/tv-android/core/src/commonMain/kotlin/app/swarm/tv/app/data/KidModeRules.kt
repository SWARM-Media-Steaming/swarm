/**
 * Kid Mode ("Family mode" on screen): what a parent allows, the PIN check, and
 * the one filter every catalog passes through before anything can show it.
 */
package app.swarm.tv.app.data

import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.security.sha256Hex
import kotlinx.serialization.Serializable

@Serializable
data class KidModeSettings(
    val enabled: Boolean,
    val pinHash: String,
    val pinSalt: String,
    val allowedKinds: Set<MediaKind>,
    /** Null means every genre is allowed. */
    val allowedGenres: Set<String>?,
    val maxMovieRating: String?,
    val maxTvRating: String?,
) {
    fun pinMatches(pin: String): Boolean = hashPin(pin, pinSalt) == pinHash
}

/**
 * A small, curated maturity ordering for exactly the two US rating scales
 * this app's scraper writes (see `swarm-media`'s TMDb certification
 * scraping) — movies and TV shows use different, incompatible scales, so
 * each gets its own ordered list rather than trying to invent a unified
 * cross-scale ranking nobody asked for. Music carries no rating concept at
 * all (see [app.swarm.tv.core.peer.CatalogEntry.rating]'s own doc comment),
 * so Kid Mode's music restriction is kind-only, never rating-based.
 */
object RatingScale {
    val MOVIE_ORDER = listOf("G", "PG", "PG-13", "R", "NC-17")
    val TV_ORDER = listOf("TV-Y", "TV-Y7", "TV-G", "TV-PG", "TV-14", "TV-MA")

    /**
     * A `null` [max] means no restriction is configured. Once a parent sets
     * a maximum, missing or unfamiliar ratings must fail closed: showing an
     * unrated R movie under a PG-13 limit is a much worse surprise than
     * temporarily hiding a title until metadata scraping identifies it.
     */
    fun isAllowed(rating: String?, max: String?, order: List<String>): Boolean {
        if (max == null) return true
        if (rating == null) return false
        val ratingIndex = order.indexOf(rating)
        val maxIndex = order.indexOf(max)
        if (ratingIndex == -1 || maxIndex == -1) return false
        return ratingIndex <= maxIndex
    }
}

/** The PIN is only ever stored as this salted hash. */
fun hashPin(pin: String, salt: String): String = sha256Hex((salt + pin).encodeToByteArray())

/** True if [entry] passes [settings] — the one predicate behind [applyKidMode]. */
fun kidModeAllows(entry: MergedEntry, settings: KidModeSettings): Boolean {
    val e = entry.entry
    if (e.kind !in settings.allowedKinds) return false
    if (settings.allowedGenres != null && e.genres.none { it in settings.allowedGenres }) return false
    return when (e.kind) {
        MediaKind.MOVIE -> RatingScale.isAllowed(e.rating, settings.maxMovieRating, RatingScale.MOVIE_ORDER)
        MediaKind.EPISODE -> RatingScale.isAllowed(e.rating, settings.maxTvRating, RatingScale.TV_ORDER)
        MediaKind.TRACK -> true
    }
}

/**
 * The single place a catalog is narrowed for Kid Mode. Every screen, search
 * and queue reads the result, so restricted titles cannot surface because one
 * of them forgot to check. Unchanged when Kid Mode is off.
 */
fun applyKidMode(entries: List<MergedEntry>, settings: KidModeSettings?): List<MergedEntry> {
    val active = settings?.takeIf { it.enabled } ?: return entries
    return entries.filter { kidModeAllows(it, active) }
}
