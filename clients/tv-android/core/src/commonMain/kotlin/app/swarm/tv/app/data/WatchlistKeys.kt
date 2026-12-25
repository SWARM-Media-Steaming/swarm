package app.swarm.tv.app.data

import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.ShowGroup

object WatchlistKeys {
    /** A fingerprint is stable when the same movie is available from multiple servers. */
    fun movie(entry: MergedEntry): String = "movie:${entry.entry.fingerprint}"

    /** Shows are client-side groups, so their normalized canonical display title is their identity. */
    fun show(show: ShowGroup): String = "show:${show.show.trim().lowercase()}"
}
