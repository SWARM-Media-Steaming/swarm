/** The strip that shows music is on, and the page it opens. */
package app.swarm.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.swarm.mobile.AppModel
import app.swarm.mobile.Page
import app.swarm.mobile.library.ArtKind
import app.swarm.mobile.playback.StreamState
import app.swarm.tv.app.ui.screens.scrubProgressFraction
import app.swarm.tv.core.catalog.RepeatMode
import app.swarm.tv.core.catalog.ShuffleMode
import app.swarm.tv.core.catalog.activeLyricIndex
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.catalog.parseSyncedLyrics
import app.swarm.tv.core.peer.TrackLyrics

@Composable
fun MiniPlayer(model: AppModel) {
    val state by model.music.state.collectAsState()
    val now = state ?: return
    Column(Modifier.fillMaxWidth().background(Swarm.SurfaceMuted)) {
        ProgressLine(scrubProgressFraction(now.positionMs, now.durationMs) ?: 0f)
        Row(
            Modifier.fillMaxWidth().clickable(onClickLabel = "Show the player", role = Role.Button) { model.navigator.open(Page.NowPlaying) }
                .padding(start = 12.dp, top = 6.dp, bottom = 6.dp, end = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Picture(
                model.library.artwork(now.entry, ArtKind.COVER),
                now.entry.entry.displayTitle(),
                Modifier.size(44.dp).clip(RoundedCornerShape(6.dp)),
                showTitle = false,
            )
            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                Text(now.entry.entry.displayTitle(), style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                val below = now.error ?: now.trouble ?: now.entry.entry.artist
                if (below != null) {
                    val color = if (now.error != null) Swarm.Error else Swarm.Muted
                    Text(below, color = color, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            PlayPause(model, now, size = 28)
            IconAction(Icons.Next, "Next song", model.music::next)
            IconAction(Icons.Close, "Stop music", model.music::close)
        }
    }
}

@Composable
private fun PlayPause(model: AppModel, now: StreamState, size: Int) {
    when {
        now.error != null -> IconAction(Icons.Repeat, "Try again", model.music::retry, size = size.dp)
        now.playing && (now.preparing || now.buffering) ->
            Box(Modifier.size(TOUCH_TARGET), contentAlignment = Alignment.Center) {
                CircularProgressIndicator(Modifier.size(24.dp), color = Swarm.Accent, strokeWidth = 2.dp)
            }
        now.playing -> IconAction(Icons.Pause, "Pause", model.music::togglePlay, size = size.dp)
        else -> IconAction(Icons.Play, "Play", model.music::togglePlay, size = size.dp)
    }
}

@Composable
fun NowPlayingPage(model: AppModel) {
    val state by model.music.state.collectAsState()
    val now = state ?: return
    var lyrics by rememberSaveable { mutableStateOf(false) }
    var reporting by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
        PageBar("Now playing", { model.back() }) {
            IconAction(Icons.More, "Report a problem", { reporting = true })
        }
        BoxWithConstraints(Modifier.fillMaxSize().padding(horizontal = 24.dp, vertical = 12.dp)) {
            if (maxWidth > maxHeight) {
                Row(horizontalArrangement = Arrangement.spacedBy(32.dp), verticalAlignment = Alignment.CenterVertically) {
                    CoverOrLyrics(model, now, lyrics, Modifier.weight(1f))
                    Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) { Controls(model, now, lyrics) { lyrics = !lyrics } }
                }
            } else {
                Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(20.dp)) {
                    CoverOrLyrics(model, now, lyrics, Modifier.weight(1f))
                    Controls(model, now, lyrics) { lyrics = !lyrics }
                }
            }
        }
    }
    if (reporting) ReportDialog(model, now.entry, now.session?.server) { reporting = false }
}

@Composable
private fun CoverOrLyrics(model: AppModel, now: StreamState, lyrics: Boolean, modifier: Modifier) {
    Box(modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        if (lyrics) {
            Lyrics(now, model.music::seekTo)
        } else {
            Picture(
                model.library.artwork(now.entry, ArtKind.COVER_FULL),
                now.entry.entry.displayTitle(),
                Modifier.aspectRatio(1f).clip(RoundedCornerShape(16.dp)),
            )
        }
    }
}

@Composable
private fun Controls(model: AppModel, now: StreamState, lyrics: Boolean, onToggleLyrics: () -> Unit) {
    val modes by model.music.modes.collectAsState()
    val likes by model.saved.likes.flow.collectAsState()
    val liked = now.entry.fingerprint in likes
    val song = now.entry.entry
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(song.displayTitle(), style = MaterialTheme.typography.titleLarge, maxLines = 2, overflow = TextOverflow.Ellipsis)
                val by = listOfNotNull(song.artist, song.album)
                if (by.isNotEmpty()) Text(by.joinToString("  •  "), color = Swarm.Muted, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            IconAction(
                if (liked) Icons.Liked else Icons.Like,
                if (liked) "Liked" else "Like",
                { model.library.toggleLike(now.entry, model.adder.deviceName) },
                tint = if (liked) Swarm.Like else Swarm.Text,
            )
        }
        val error = now.error
        if (error != null) {
            Banner(error, color = Swarm.Error) { SwarmButton("Try again", model.music::retry) }
        } else {
            now.trouble?.let { Text(it, color = Swarm.AccentHot) }
            ScrubBar(now.positionMs, now.durationMs, model.music::seekTo)
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
            IconAction(
                Icons.Shuffle,
                shuffleLabel(modes.shuffle),
                model.music::toggleShuffle,
                tint = if (modes.shuffle == ShuffleMode.OFF) Swarm.Muted else Swarm.Accent,
            )
            IconAction(Icons.Previous, "Previous song", model.music::previous, size = 36.dp)
            PlayPause(model, now, size = 52)
            IconAction(Icons.Next, "Next song", model.music::next, size = 36.dp)
            IconAction(
                Icons.Repeat,
                repeatLabel(modes.repeat),
                model.music::toggleRepeat,
                tint = if (modes.repeat == RepeatMode.OFF) Swarm.Muted else Swarm.Accent,
            )
        }
        // The icons only say on or off; which of the modes it is has to be written out.
        val on = listOfNotNull(
            shuffleLabel(modes.shuffle).takeIf { modes.shuffle != ShuffleMode.OFF },
            repeatLabel(modes.repeat).takeIf { modes.repeat != RepeatMode.OFF },
        )
        if (on.isNotEmpty()) {
            Text(on.joinToString("  •  "), Modifier.fillMaxWidth(), Swarm.Accent, style = MaterialTheme.typography.labelMedium, textAlign = TextAlign.Center)
        }
        SwarmButton(if (lyrics) "Hide lyrics" else "Lyrics", onToggleLyrics, Modifier.align(Alignment.CenterHorizontally), quiet = true)
    }
}

private fun shuffleLabel(mode: ShuffleMode) = when (mode) {
    ShuffleMode.OFF -> "Shuffle off"
    ShuffleMode.ALBUM -> "Shuffle album"
    ShuffleMode.ALL_SONGS -> "Shuffle all songs"
}

private fun repeatLabel(mode: RepeatMode) = when (mode) {
    RepeatMode.OFF -> "Repeat off"
    RepeatMode.ONE -> "Repeat song"
    RepeatMode.ALBUM -> "Repeat album"
}

@Composable
private fun Lyrics(now: StreamState, onSeekTo: (Long) -> Unit) {
    val lyrics: TrackLyrics? = now.session?.source?.lyrics
    val lines = remember(lyrics) { lyrics?.syncedLyrics?.let(::parseSyncedLyrics).orEmpty() }
    val plain = lyrics?.plainLyrics?.takeIf(String::isNotBlank)
    when {
        lines.isNotEmpty() -> {
            val active = activeLyricIndex(lines, now.positionMs)
            val list = rememberLazyListState()
            LaunchedEffect(active) {
                // Keeps the line being sung in view, but not while someone is reading ahead.
                if (active >= 0 && !list.isScrollInProgress) list.animateScrollToItem((active - 2).coerceAtLeast(0))
            }
            LazyColumn(Modifier.fillMaxSize(), list, PaddingValues(vertical = 12.dp)) {
                itemsIndexed(lines) { index, line ->
                    Text(
                        line.text,
                        Modifier.fillMaxWidth().clickable(onClickLabel = "Play from here") { onSeekTo(line.timeMs) }
                            .heightIn(min = TOUCH_TARGET).padding(vertical = 8.dp),
                        color = if (index == active) Swarm.Accent else Swarm.Muted,
                        fontWeight = if (index == active) FontWeight.Bold else FontWeight.Normal,
                        style = MaterialTheme.typography.titleMedium,
                    )
                }
            }
        }
        plain != null -> Text(plain, Modifier.fillMaxSize().verticalScroll(rememberScrollState()), style = MaterialTheme.typography.titleMedium)
        lyrics?.instrumental == true -> Text("Instrumental", color = Swarm.Muted, style = MaterialTheme.typography.titleLarge)
        else -> Text("No lyrics for this song.", color = Swarm.Muted)
    }
}
