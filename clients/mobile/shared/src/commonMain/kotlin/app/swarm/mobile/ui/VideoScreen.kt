/** The picture with its touch controls. Shown over everything while a video is open. */
package app.swarm.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.swarm.mobile.AppModel
import app.swarm.mobile.platform.TrackChoice
import app.swarm.mobile.playback.StreamState
import app.swarm.mobile.playback.VideoOffers
import app.swarm.mobile.playback.skipLabel
import app.swarm.tv.app.data.episodeNumberLabel
import app.swarm.tv.app.ui.screens.PLAYBACK_SEEK_STEP_MS
import app.swarm.tv.app.ui.screens.formatPlaybackClock
import app.swarm.tv.core.catalog.displayTitle
import kotlinx.coroutines.delay

private const val HIDE_CONTROLS_MS = 4_000L

private enum class Sheet { TRACKS, REPORT }

@Composable
fun VideoScreen(model: AppModel) {
    val video = model.video
    val state by video.state.collectAsState()
    val offers by video.offers.collectAsState()
    val now = state ?: return
    var controls by rememberSaveable { mutableStateOf(true) }
    var turned by rememberSaveable { mutableStateOf(false) }
    var touches by remember { mutableIntStateOf(0) }
    var sheet by remember { mutableStateOf<Sheet?>(null) }
    val accessibility = LocalAccessibilityManager.current
    LaunchedEffect(controls, touches, now.playing, sheet) {
        if (!controls || !now.playing || sheet != null) return@LaunchedEffect
        // Longer, or for good, for viewers whose device settings ask for more time.
        delay(accessibility?.calculateRecommendedTimeoutMillis(HIDE_CONTROLS_MS, containsControls = true) ?: HIDE_CONTROLS_MS)
        controls = false
    }
    BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black)) {
        video.engine.Picture(Modifier.fillMaxSize(), fullScreen = maxWidth > maxHeight, turnToLandscape = turned)
        Box(
            Modifier.fillMaxSize().clickable(
                remember { MutableInteractionSource() },
                indication = null,
                onClickLabel = if (controls) "Hide controls" else "Show controls",
            ) { controls = !controls },
        )
        val error = now.error
        if (error != null) {
            Failure(error, onRetry = video::retry, onBack = { model.back() })
        } else {
            if (controls || !now.playing) {
                Controls(
                    now,
                    offers,
                    turned,
                    onBack = { model.back() },
                    onTogglePlay = { touches++; video.togglePlay() },
                    onSeekBy = { touches++; video.seekBy(it) },
                    onSeekTo = { touches++; video.seekTo(it) },
                    onNext = video::playNext,
                    onTurn = { touches++; turned = !turned },
                    onTracks = { sheet = Sheet.TRACKS },
                    onReport = { sheet = Sheet.REPORT },
                )
            } else if (now.preparing || now.buffering) {
                CircularProgressIndicator(Modifier.align(Alignment.Center), color = Swarm.Accent)
            }
            Offers(model, offers, raised = controls || !now.playing)
        }
        now.trouble?.let {
            Banner(it, Modifier.align(Alignment.TopCenter).windowInsetsPadding(WindowInsets.safeDrawing).widthIn(max = 480.dp).padding(16.dp))
        }
    }
    when (sheet) {
        Sheet.TRACKS -> TracksDialog(now, video::selectAudio, video::selectSubtitles) { sheet = null }
        Sheet.REPORT -> ReportDialog(model, now.entry, now.session?.server) { sheet = null }
        null -> Unit
    }
}

/** Playback has stopped for good. Always leaves two ways on. */
@Composable
private fun BoxScope.Failure(message: String, onRetry: () -> Unit, onBack: () -> Unit) {
    Banner(message, Modifier.align(Alignment.Center).widthIn(max = 480.dp).padding(24.dp), Swarm.Error) {
        SwarmButton("Try again", onRetry)
        SwarmButton("Back", onBack, quiet = true)
    }
}

@Composable
private fun Controls(
    now: StreamState,
    offers: VideoOffers,
    turned: Boolean,
    onBack: () -> Unit,
    onTogglePlay: () -> Unit,
    onSeekBy: (Long) -> Unit,
    onSeekTo: (Long) -> Unit,
    onNext: () -> Unit,
    onTurn: () -> Unit,
    onTracks: () -> Unit,
    onReport: () -> Unit,
) {
    Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.55f)).windowInsetsPadding(WindowInsets.safeDrawing)) {
        Row(Modifier.align(Alignment.TopCenter).fillMaxWidth().padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconAction(Icons.Back, "Back", onBack)
            Column(Modifier.weight(1f).padding(horizontal = 8.dp)) {
                Text(now.entry.entry.displayTitle(), style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                episodeNumberLabel(now.entry)?.let {
                    Text(it, color = Swarm.Muted, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            IconAction(Icons.Subtitles, "Audio and subtitles", onTracks)
            IconAction(Icons.More, "Report a problem", onReport)
        }
        Row(
            Modifier.align(Alignment.Center),
            horizontalArrangement = Arrangement.spacedBy(28.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val ready = now.session != null
            if (ready) SkipBy(forward = false) { onSeekBy(-PLAYBACK_SEEK_STEP_MS) }
            if (now.preparing || now.buffering) {
                CircularProgressIndicator(color = Swarm.Accent)
            } else {
                IconAction(if (now.playing) Icons.Pause else Icons.Play, if (now.playing) "Pause" else "Play", onTogglePlay, size = 56.dp)
            }
            if (ready) SkipBy(forward = true) { onSeekBy(PLAYBACK_SEEK_STEP_MS) }
        }
        Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
            ScrubBar(now.positionMs, now.durationMs, onSeekTo)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f))
                if (offers.next != null) IconAction(Icons.Next, "Next episode", onNext)
                IconAction(
                    if (turned) Icons.LeaveFullScreen else Icons.FullScreen,
                    if (turned) "Leave full screen" else "Full screen",
                    onTurn,
                )
            }
        }
    }
}

@Composable
private fun SkipBy(forward: Boolean, onClick: () -> Unit) {
    Box(contentAlignment = Alignment.Center) {
        IconAction(
            Icons.Rewind,
            if (forward) "Forward 15 seconds" else "Back 15 seconds",
            onClick,
            Modifier.graphicsLayer { scaleX = if (forward) -1f else 1f },
            size = 44.dp,
        )
        // Part of the drawing, so it keeps the size of the arrow around it whatever the text size.
        val size = with(LocalDensity.current) { 11.dp.toSp() }
        Text(
            "15",
            Modifier.padding(top = 5.dp).clearAndSetSemantics { },
            style = MaterialTheme.typography.labelSmall.copy(fontSize = size),
        )
    }
}

/** Follows playback, except while a finger is on it. Also used for music. */
@Composable
fun ScrubBar(positionMs: Long, durationMs: Long?, onSeekTo: (Long) -> Unit, modifier: Modifier = Modifier) {
    val length = durationMs?.takeIf { it > 0 }
    var dragged by remember { mutableStateOf(false) }
    var target by remember { mutableFloatStateOf(0f) }
    val shown = if (dragged) target.toLong() else positionMs
    val clock = formatPlaybackClock(shown) + length?.let { " of ${formatPlaybackClock(it)}" }.orEmpty()
    Column(modifier) {
        Slider(
            value = shown.toFloat().coerceIn(0f, (length ?: 1L).toFloat()),
            onValueChange = {
                dragged = true
                target = it
            },
            onValueChangeFinished = {
                onSeekTo(target.toLong())
                dragged = false
            },
            modifier = Modifier.semantics {
                contentDescription = "Position"
                stateDescription = clock
            },
            enabled = length != null,
            valueRange = 0f..(length ?: 1L).toFloat(),
            colors = SliderDefaults.colors(
                thumbColor = Color.White,
                activeTrackColor = Swarm.Accent,
                inactiveTrackColor = Color.White.copy(alpha = 0.3f),
            ),
        )
        Row {
            Text(formatPlaybackClock(shown), Modifier.weight(1f), style = MaterialTheme.typography.labelMedium)
            if (length != null) Text(formatPlaybackClock(length), style = MaterialTheme.typography.labelMedium)
        }
    }
}

/** Skip buttons and Up Next, which show with or without the controls. */
@Composable
private fun BoxScope.Offers(model: AppModel, offers: VideoOffers, raised: Boolean) {
    val video = model.video
    val place = Modifier.align(Alignment.BottomEnd).windowInsetsPadding(WindowInsets.safeDrawing)
        .padding(end = 16.dp, bottom = if (raised) 124.dp else 24.dp)
    val next = offers.next
    val secs = offers.upNextInSecs
    if (next != null && secs != null) {
        Column(
            place.widthIn(max = 340.dp).clip(RoundedCornerShape(14.dp)).background(Swarm.Surface).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text("Up next in $secs", color = Swarm.Muted, style = MaterialTheme.typography.labelLarge)
            Text(episodeNumberLabel(next) ?: next.entry.displayTitle(), style = MaterialTheme.typography.titleMedium)
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                SwarmButton("Play now", video::playNext)
                SwarmButton("Cancel", video::cancelUpNext, quiet = true)
            }
        }
    } else {
        offers.skip?.let { SwarmButton(skipLabel(it), video::skip, place) }
    }
}

@Composable
private fun TracksDialog(now: StreamState, onAudio: (String) -> Unit, onSubtitles: (String?) -> Unit, onDismiss: () -> Unit) {
    ChoiceDialog("Audio and subtitles", onDismiss) {
        Heading("Audio")
        if (now.audioTracks.isEmpty()) Text("Only one track", color = Swarm.Muted)
        now.audioTracks.forEach { ChoiceRow(it.label, it.selected) { onAudio(it.id) } }
        Heading("Subtitles", Modifier.padding(top = 16.dp))
        ChoiceRow("Off", now.subtitleTracks.none(TrackChoice::selected)) { onSubtitles(null) }
        now.subtitleTracks.forEach { ChoiceRow(it.label, it.selected) { onSubtitles(it.id) } }
    }
}
