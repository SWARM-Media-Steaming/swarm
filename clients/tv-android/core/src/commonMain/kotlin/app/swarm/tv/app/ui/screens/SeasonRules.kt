/** Season and episode ordering, and which episode "Resume" means. */
package app.swarm.tv.app.ui.screens

import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.SeasonGroup
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.watch.WatchState
import app.swarm.tv.core.watch.stateFor

/**
 * The most recently started-but-unfinished episode of [show], or null when
 * every episode is either untouched or already watched. Drives the
 * season-pane Resume button (#152): a show that was watched and stopped
 * offers Resume here even after it has aged out of the capped Continue
 * Watching row. "Started" means a saved position past 0s; "unfinished"
 * means the saved state is not yet flagged watched (95%+, see [WatchState]).
 */
fun resumeEpisode(show: ShowGroup, watchStates: Map<String, WatchState>): MergedEntry? =
    show.seasons.asSequence()
        .flatMap { it.episodes.asSequence() }
        .mapNotNull { episode ->
            val saved = watchStates.stateFor(episode.entry)
            if (saved == null || saved.watched || saved.positionSecs <= 0.0) null else episode to saved
        }
        .maxByOrNull { it.second.updatedAt }
        ?.first

/**
 * Left-pane order: real seasons ascending, then Specials (season 0), then
 * the unnumbered bucket — so the list reads Season 1…N with bonus content
 * after it, rather than Specials sorting ahead of Season 1.
 */
fun seasonPaneOrder(seasons: List<SeasonGroup>): List<SeasonGroup> =
    seasons.sortedWith(
        compareBy<SeasonGroup>(
            {
                when (val n = it.season) {
                    null -> 2
                    else -> if (n > 0) 0 else 1
                }
            },
            { it.season ?: 0 },
        ),
    )

/**
 * The season the screen opens on: the one holding the episode in progress
 * ([resumeEpisode]), else the first real season, else whatever comes first.
 */
fun defaultSeason(show: ShowGroup, watchStates: Map<String, WatchState>): SeasonGroup? {
    val resumeKey = resumeEpisode(show, watchStates)?.entry?.entryKey
    val ordered = seasonPaneOrder(show.seasons)
    return resumeKey?.let { key -> ordered.firstOrNull { s -> s.episodes.any { it.entry.entryKey == key } } }
        ?: ordered.firstOrNull()
}

/** Short duration label for an episode row: "45m", "1h 05m"; null when unknown. */
fun episodeDurationLabel(durationSecs: Double?): String? {
    val totalMinutes = durationSecs?.takeIf { it > 0.0 && it.isFinite() }?.let { (it / 60.0).toLong() } ?: return null
    if (totalMinutes < 1) return "<1m"
    val hours = totalMinutes / 60
    val minutes = totalMinutes % 60
    return if (hours > 0) "${hours}h ${minutes.toString().padStart(2, '0')}m" else "${minutes}m"
}

/**
 * Season 0 is the real-world Plex/Kodi/TheTVDB convention for a show's
 * bonus/extra content (featurettes, interviews, deleted scenes...) — a
 * single show-level bucket, not tied to any one real season. `null` means
 * classify() found no season signal at all, a different, unrelated case.
 */
fun seasonLabel(season: Int?): String = when (season) {
    null -> "Unnumbered"
    0 -> "Specials"
    else -> "Season $season"
}
