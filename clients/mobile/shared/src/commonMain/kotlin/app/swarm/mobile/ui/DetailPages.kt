/** One movie, one show with its seasons, and one artist with their albums. */
package app.swarm.mobile.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.swarm.mobile.AppModel
import app.swarm.mobile.Page
import app.swarm.mobile.library.ArtKind
import app.swarm.mobile.library.BrowseAll
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.app.data.WatchlistKeys
import app.swarm.tv.app.ui.screens.KindFilter
import app.swarm.tv.app.ui.screens.defaultSeason
import app.swarm.tv.app.ui.screens.episodeDurationLabel
import app.swarm.tv.app.ui.screens.formatPlaybackClock
import app.swarm.tv.app.ui.screens.progressFraction
import app.swarm.tv.app.ui.screens.resumeEpisode
import app.swarm.tv.app.ui.screens.seasonLabel
import app.swarm.tv.app.ui.screens.seasonPaneOrder
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.watch.WatchState
import app.swarm.tv.core.watch.stateFor

@Composable
private fun Gone(model: AppModel) {
    Column {
        PageBar("", { model.back() })
        Text("This isn't in the library any more.", Modifier.padding(PAGE_PADDING), color = Swarm.Muted)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun MoviePage(model: AppModel, fingerprint: String, wide: Boolean) {
    val view by model.library.view.collectAsState()
    val movie = view.entry(fingerprint) ?: return Gone(model)
    val states by model.saved.watchStates.flow.collectAsState()
    val watched = states.stateFor(movie.entry)
    val resumeSecs = watched?.takeUnless { it.watched }?.positionSecs?.takeIf { it > 0 }
    val extras = remember(view, movie) { CatalogGrouping.movieExtras(movie, view.entries) }
    val details = movie.entry
    LazyColumn(contentPadding = PaddingValues(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        item { PageBar(details.displayTitle(), { model.back() }) }
        item {
            Row(Modifier.padding(horizontal = PAGE_PADDING), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                Picture(
                    model.library.poster(movie),
                    details.displayTitle(),
                    Modifier.width(if (wide) 180.dp else 120.dp).aspectRatio(2f / 3f).clip(RoundedCornerShape(10.dp)),
                )
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(details.displayTitle(), style = MaterialTheme.typography.headlineMedium)
                    val facts = listOfNotNull(details.year?.toString(), details.rating, episodeDurationLabel(details.durationSecs))
                    if (facts.isNotEmpty()) Text(facts.joinToString("  •  "), color = Swarm.Muted)
                    if (watched?.watched == true) Text("Watched", color = Swarm.Green, style = MaterialTheme.typography.labelLarge)
                }
            }
        }
        item {
            FlowRow(
                Modifier.padding(horizontal = PAGE_PADDING),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                val resume = resumeSecs?.let { "Resume from ${formatPlaybackClock((it * 1_000).toLong())}" }
                SwarmButton(resume ?: "Play", { model.play(movie) }, icon = Icons.Play)
                if (resume != null) SwarmButton("Start over", { model.play(movie, fromStart = true) }, quiet = true)
                LikeButton(model, movie)
                WatchlistButton(model, WatchlistKeys.movie(movie)) { model.library.toggleWatchlist(movie) }
                ReportButton(model, movie)
            }
        }
        if (details.genres.isNotEmpty()) {
            item {
                LazyRow(contentPadding = PaddingValues(horizontal = PAGE_PADDING), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(details.genres) { genre ->
                        Chip(genre, selected = false, { model.navigator.open(Page.Grid(BrowseAll(KindFilter.MOVIES, genre))) })
                    }
                }
            }
        }
        details.overview?.takeIf(String::isNotBlank)?.let { overview ->
            item { Text(overview, Modifier.padding(horizontal = PAGE_PADDING), color = Swarm.Muted) }
        }
        if (details.cast.isNotEmpty()) {
            item {
                Column(Modifier.padding(horizontal = PAGE_PADDING), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Heading("Cast")
                    Text(details.cast.take(8).joinToString("  •  ") { it.name }, color = Swarm.Muted)
                }
            }
        }
        if (extras.isNotEmpty()) {
            item { Heading("Extras", Modifier.padding(horizontal = PAGE_PADDING)) }
            items(extras, key = { it.fingerprint }) { extra ->
                PlayRow(
                    model,
                    extra,
                    title = extra.entry.extraTitle ?: extra.entry.title,
                    note = CatalogGrouping.extraTypeLabel(extra.entry.extraType),
                    watched = states.stateFor(extra.entry),
                )
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ShowPage(model: AppModel, name: String, wide: Boolean) {
    val view by model.library.view.collectAsState()
    val show = view.show(name) ?: return Gone(model)
    val states by model.saved.watchStates.flow.collectAsState()
    val seasons = remember(show) { seasonPaneOrder(show.seasons) }
    val opening = remember(show) { defaultSeason(show, model.saved.watchStates.value) }
    var chosen by rememberSaveable { mutableStateOf(opening?.let { seasonLabel(it.season) }) }
    val season = seasons.firstOrNull { seasonLabel(it.season) == chosen } ?: seasons.first()
    val resume = resumeEpisode(show, states)
    LazyColumn(contentPadding = PaddingValues(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        item { PageBar(show.show, { model.back() }) }
        item {
            Row(Modifier.padding(horizontal = PAGE_PADDING), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                val art = model.library.artwork(season.episodes.first(), ArtKind.SEASON)
                Picture(art, show.show, Modifier.width(if (wide) 180.dp else 110.dp).aspectRatio(2f / 3f).clip(RoundedCornerShape(10.dp)))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(show.show, style = MaterialTheme.typography.headlineMedium)
                    val real = CatalogGrouping.previewSeasons(show).size
                    Text("$real season" + if (real == 1) "" else "s", color = Swarm.Muted)
                    if (resume != null) {
                        val where = listOfNotNull(resume.entry.season?.let { "S$it" }, resume.entry.episode?.let { "E$it" })
                        SwarmButton("Resume ${where.joinToString(" ")}".trim(), { model.play(resume) }, icon = Icons.Play)
                    }
                    WatchlistButton(model, WatchlistKeys.show(show)) { model.library.toggleWatchlist(show) }
                }
            }
        }
        item {
            LazyRow(contentPadding = PaddingValues(horizontal = PAGE_PADDING), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                items(seasons, key = { seasonLabel(it.season) }) {
                    val label = seasonLabel(it.season)
                    Chip(label, selected = it == season, { chosen = label })
                }
            }
        }
        items(CatalogGrouping.seasonEpisodes(season), key = { it.fingerprint }) { episode ->
            PlayRow(
                model,
                episode,
                title = listOfNotNull(episode.entry.episode?.toString(), episode.entry.episodeTitle ?: episode.entry.title).joinToString(". "),
                note = episodeDurationLabel(episode.entry.durationSecs),
                watched = states.stateFor(episode.entry),
                about = episode.entry.overview,
            )
        }
        val extras = CatalogGrouping.seasonExtras(season)
        if (extras.isNotEmpty()) {
            item { Heading("Extras", Modifier.padding(horizontal = PAGE_PADDING)) }
            items(extras, key = { it.fingerprint }) { extra ->
                PlayRow(
                    model,
                    extra,
                    title = extra.entry.extraTitle ?: extra.entry.episodeTitle ?: extra.entry.title,
                    note = CatalogGrouping.extraTypeLabel(extra.entry.extraType),
                    watched = states.stateFor(extra.entry),
                )
            }
        }
    }
}

/** An episode or extra: press it to play it. */
@Composable
private fun PlayRow(model: AppModel, entry: MergedEntry, title: String, note: String?, watched: WatchState?, about: String? = null) {
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = "Play", role = Role.Button) { model.play(entry) }
            .padding(horizontal = PAGE_PADDING, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.width(128.dp)) {
            Picture(
                model.library.artwork(entry, ArtKind.STILL),
                title,
                Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(8.dp)),
                showTitle = false,
            )
            watched?.takeIf { !it.watched && it.positionSecs > 0 }
                ?.let { ProgressLine(it.progressFraction(), Modifier.padding(top = 4.dp)) }
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            val facts = listOfNotNull(note, "Watched".takeIf { watched?.watched == true })
            if (facts.isNotEmpty()) Text(facts.joinToString("  •  "), color = Swarm.Muted, style = MaterialTheme.typography.labelMedium)
            if (!about.isNullOrBlank()) {
                Text(about, color = Swarm.Muted, style = MaterialTheme.typography.bodySmall, maxLines = 3, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
fun ArtistPage(model: AppModel, name: String) {
    val view by model.library.view.collectAsState()
    val artist = view.artist(name) ?: return Gone(model)
    val playing by model.music.state.collectAsState()
    LazyColumn(contentPadding = PaddingValues(bottom = 24.dp)) {
        item { PageBar(artist.artist, { model.back() }) }
        item {
            Row(
                Modifier.padding(horizontal = PAGE_PADDING, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                val first = artist.albums.first().tracks.first()
                Picture(
                    model.library.artwork(first, ArtKind.ARTIST),
                    artist.artist,
                    Modifier.size(96.dp).clip(CircleShape),
                    showTitle = false,
                    fallback = model.library.artwork(first, ArtKind.COVER),
                )
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(artist.artist, style = MaterialTheme.typography.headlineMedium)
                    val count = artist.albums.size
                    Text("$count album" + if (count == 1) "" else "s", color = Swarm.Muted)
                }
            }
        }
        artist.albums.forEach { album ->
            item("album:${album.album}") {
                Row(
                    Modifier.fillMaxWidth().padding(start = PAGE_PADDING, end = PAGE_PADDING, top = 20.dp, bottom = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val first = album.tracks.first()
                    Picture(model.library.artwork(first, ArtKind.COVER), album.album, Modifier.size(88.dp).clip(RoundedCornerShape(8.dp)))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Heading(album.album)
                        first.entry.year?.let { Text(it.toString(), color = Swarm.Muted) }
                        SwarmButton("Play album", { model.play(first) }, icon = Icons.Play, quiet = true)
                    }
                }
            }
            items(album.tracks, key = { it.fingerprint }) { track ->
                TrackRow(track, playing = playing?.entry?.fingerprint == track.fingerprint) { model.play(track) }
            }
        }
    }
}

@Composable
private fun TrackRow(track: MergedEntry, playing: Boolean, onClick: () -> Unit) {
    val color = if (playing) Swarm.Accent else Swarm.Text
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = "Play", role = Role.Button, onClick = onClick)
            .heightIn(min = TOUCH_TARGET).padding(horizontal = PAGE_PADDING, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.width(28.dp)) {
            if (playing) {
                Icon(Icons.Music, "Now playing", Modifier.size(20.dp), tint = color)
            } else {
                Text(track.entry.trackNumber?.toString().orEmpty(), color = Swarm.Muted)
            }
        }
        Text(track.entry.displayTitle(), Modifier.weight(1f), color = color)
        track.entry.durationSecs?.takeIf { it > 0 }?.let {
            Text(formatPlaybackClock((it * 1_000).toLong()), color = Swarm.Muted, style = MaterialTheme.typography.labelMedium)
        }
    }
}

@Composable
private fun LikeButton(model: AppModel, entry: MergedEntry) {
    val likes by model.saved.likes.flow.collectAsState()
    val liked = entry.fingerprint in likes
    SwarmButton(
        if (liked) "Liked" else "Like",
        { model.library.toggleLike(entry, model.adder.deviceName) },
        icon = if (liked) Icons.Liked else Icons.Like,
        quiet = true,
    )
}

@Composable
private fun WatchlistButton(model: AppModel, key: String, onToggle: () -> Unit) {
    val watchlist by model.saved.watchlist.flow.collectAsState()
    val listed = key in watchlist
    SwarmButton(if (listed) "In Watchlist" else "Watchlist", onToggle, icon = if (listed) Icons.Check else Icons.Add, quiet = true)
}

@Composable
private fun ReportButton(model: AppModel, entry: MergedEntry) {
    var choosing by remember { mutableStateOf(false) }
    SwarmButton("Report a problem", { choosing = true }, quiet = true)
    if (choosing) ReportDialog(model, entry, playingFrom = null) { choosing = false }
}

/** What kind of problem it is. The rest of the report is filled in by the app. */
@Composable
fun ReportDialog(model: AppModel, entry: MergedEntry, playingFrom: SwarmDevice?, onDismiss: () -> Unit) {
    ChoiceDialog("What's wrong?", onDismiss) {
        ProblemReportCategory.entries.forEach { category ->
            ChoiceRow(category.label, chosen = false) {
                model.reporter.byViewer(entry, category, playingFrom)
                onDismiss()
            }
        }
    }
}
