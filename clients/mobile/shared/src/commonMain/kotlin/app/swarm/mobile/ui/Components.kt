/** The pieces every screen is built from. */
package app.swarm.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.swarm.mobile.Notice
import app.swarm.mobile.NoticeKind
import app.swarm.mobile.Notices
import app.swarm.mobile.library.Artwork
import coil3.compose.AsyncImage
import coil3.compose.LocalPlatformContext
import coil3.request.ImageRequest
import kotlinx.coroutines.delay

/** The smallest thing a finger can be asked to hit. */
val TOUCH_TARGET = 48.dp
val PAGE_PADDING = 16.dp

/**
 * SWARM's one button: white, gold while a finger is on it, and cyan while a
 * keyboard's focus is. A [quiet] one is for what sits next to the main action.
 */
@Composable
fun SwarmButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    quiet: Boolean = false,
    danger: Boolean = false,
) {
    val touches = remember { MutableInteractionSource() }
    val pressed by touches.collectIsPressedAsState()
    val focused by touches.collectIsFocusedAsState()
    val container = when {
        pressed -> Swarm.AccentHot
        focused -> Swarm.Accent
        quiet -> Swarm.SurfaceMuted
        else -> Color.White
    }
    val content = when {
        pressed -> Swarm.OnAccentHot
        focused -> Swarm.OnAccent
        danger -> if (quiet) Swarm.Error else Color(0xFFB3123A)
        quiet -> Swarm.Text
        else -> Swarm.OnWhite
    }
    Button(
        onClick = onClick,
        modifier = modifier.heightIn(min = TOUCH_TARGET),
        enabled = enabled,
        shape = RoundedCornerShape(12.dp),
        interactionSource = touches,
        contentPadding = PaddingValues(horizontal = 18.dp, vertical = 10.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = container,
            contentColor = content,
            disabledContainerColor = Swarm.SurfaceMuted.copy(alpha = 0.6f),
            disabledContentColor = Swarm.Muted.copy(alpha = 0.6f),
        ),
    ) {
        if (icon != null) {
            Icon(icon, contentDescription = null, Modifier.size(20.dp))
            Spacer(Modifier.width(8.dp))
        }
        Text(label, textAlign = TextAlign.Center)
    }
}

/** An icon that does something. [label] is what a screen reader says. */
@Composable
fun IconAction(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    tint: Color = Swarm.Text,
    size: Dp = 26.dp,
) {
    val touches = remember { MutableInteractionSource() }
    val pressed by touches.collectIsPressedAsState()
    IconButton(onClick, modifier.size(maxOf(TOUCH_TARGET, size + 16.dp)), interactionSource = touches) {
        Icon(icon, label, Modifier.size(size), tint = if (pressed) Swarm.AccentHot else tint)
    }
}

/** A choice among others, or a filter. */
@Composable
fun Chip(label: String, selected: Boolean, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(20.dp)
    val touches = remember { MutableInteractionSource() }
    val pressed by touches.collectIsPressedAsState()
    Box(modifier.heightIn(min = TOUCH_TARGET), contentAlignment = Alignment.Center) {
        Text(
            label,
            Modifier
                .clip(shape)
                .background(if (pressed) Swarm.AccentHot else if (selected) Swarm.Accent else Swarm.SurfaceMuted)
                .selectable(selected, touches, indication = null, role = Role.Button, onClick = onClick)
                .padding(horizontal = 16.dp, vertical = 10.dp),
            color = if (pressed) Swarm.OnAccentHot else if (selected) Swarm.OnAccent else Swarm.Text,
            style = MaterialTheme.typography.labelLarge,
            maxLines = 1,
        )
    }
}

@Composable
fun Heading(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge)
}

/** The bar at the top of a page that was opened from another one. */
@Composable
fun PageBar(title: String, onBack: () -> Unit, modifier: Modifier = Modifier, actions: @Composable RowScope.() -> Unit = {}) {
    Row(modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        IconAction(Icons.Back, "Back", onBack)
        Text(
            title,
            Modifier.weight(1f).padding(horizontal = 8.dp).semantics { heading() },
            style = MaterialTheme.typography.titleLarge,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        actions()
    }
}

/**
 * Artwork, over the title it stands for until the picture arrives, or for
 * good when there is none. [fallback] is shown when the server has no [art].
 */
@Composable
fun Picture(
    art: Artwork?,
    title: String,
    modifier: Modifier = Modifier,
    scale: ContentScale = ContentScale.Crop,
    showTitle: Boolean = true,
    fallback: Artwork? = null,
) {
    var missing by remember(art) { mutableStateOf(art == null) }
    val shown = if (missing) fallback else art
    Box(modifier.background(Swarm.SurfaceMuted).clearAndSetSemantics { }, contentAlignment = Alignment.Center) {
        if (showTitle) {
            Text(
                title,
                Modifier.padding(10.dp),
                color = Swarm.Muted,
                style = MaterialTheme.typography.labelMedium,
                textAlign = TextAlign.Center,
                maxLines = 4,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (shown != null) {
            val context = LocalPlatformContext.current
            val request = remember(shown) {
                // The address holds this launch's secret, so it must never name a cached file.
                ImageRequest.Builder(context).data(shown.url).memoryCacheKey(shown.cacheKey).diskCacheKey(shown.cacheKey).build()
            }
            AsyncImage(
                request,
                contentDescription = null,
                Modifier.fillMaxSize(),
                contentScale = scale,
                onError = { if (shown == art) missing = true },
            )
        }
    }
}

/** One title on a shelf or in a grid. [shape] is the picture's width over its height. */
@Composable
fun MediaCard(
    title: String,
    art: Artwork?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    progress: Float? = null,
    shape: Float = 2f / 3f,
) {
    val touches = remember { MutableInteractionSource() }
    val pressed by touches.collectIsPressedAsState()
    val focused by touches.collectIsFocusedAsState()
    val edge = if (pressed) Swarm.AccentHot else if (focused) Swarm.Accent else Swarm.Border
    Column(
        modifier
            .clickable(touches, indication = null, role = Role.Button, onClick = onClick)
            // iPhone reads this in place of the card's text, so it holds the details line too.
            .semantics { this[SemanticsProperties.ContentDescription] = listOfNotNull(title, subtitle) },
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box {
            Picture(
                art,
                title,
                Modifier.fillMaxWidth().aspectRatio(shape).clip(RoundedCornerShape(10.dp)).border(1.dp, edge, RoundedCornerShape(10.dp)),
            )
            if (progress != null) ProgressLine(progress, Modifier.align(Alignment.BottomCenter).padding(8.dp))
        }
        if (subtitle != null) {
            Text(subtitle, color = Swarm.Muted, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
fun ProgressLine(fraction: Float, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(2.dp)
    Box(modifier.fillMaxWidth().heightIn(min = 4.dp).clip(shape).background(Color.Black.copy(alpha = 0.6f))) {
        Box(Modifier.fillMaxWidth(fraction.coerceIn(0f, 1f)).heightIn(min = 4.dp).clip(shape).background(Swarm.Accent))
    }
}

/** Something is wrong. Says what, and offers the ways on. */
@Composable
fun Banner(message: String, modifier: Modifier = Modifier, color: Color = Swarm.AccentHot, actions: @Composable RowScope.() -> Unit = {}) {
    val shape = RoundedCornerShape(12.dp)
    Column(
        modifier.fillMaxWidth().clip(shape).background(Swarm.Surface).border(1.dp, color.copy(alpha = 0.6f), shape)
            .padding(horizontal = 14.dp, vertical = 12.dp).semantics { liveRegion = LiveRegionMode.Polite },
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(message, style = MaterialTheme.typography.bodyMedium)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), content = actions)
    }
}

@Composable
fun Waiting(message: String, modifier: Modifier = Modifier) {
    Column(
        modifier.semantics { liveRegion = LiveRegionMode.Polite },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        CircularProgressIndicator(color = Swarm.Accent)
        Text(message, color = Swarm.Muted, textAlign = TextAlign.Center)
    }
}

@Composable
fun ConfirmDialog(title: String, message: String, confirm: String, onConfirm: () -> Unit, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Swarm.Surface,
        title = { Text(title) },
        text = { Text(message) },
        confirmButton = { TextButton(onConfirm) { Text(confirm, color = Swarm.Error) } },
        dismissButton = { TextButton(onDismiss) { Text("Cancel", color = Swarm.Text) } },
    )
}

/** One of a short list. The one in use is marked, for sighted and screen reader users alike. */
@Composable
fun ChoiceRow(label: String, chosen: Boolean, onChoose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = TOUCH_TARGET).clip(RoundedCornerShape(8.dp))
            .selectable(chosen, role = Role.RadioButton, onClick = onChoose).padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, Modifier.weight(1f), color = if (chosen) Swarm.Accent else Swarm.Text)
        if (chosen) Icon(Icons.Check, contentDescription = null, Modifier.size(20.dp), tint = Swarm.Accent)
    }
}

@Composable
fun ChoiceDialog(title: String, onDismiss: () -> Unit, choices: @Composable ColumnScope.() -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Swarm.Surface,
        title = { Text(title) },
        text = { Column(Modifier.verticalScroll(rememberScrollState()), content = choices) },
        confirmButton = { TextButton(onDismiss) { Text("Close", color = Swarm.Text) } },
    )
}

/** Notices slide in over whatever is up, and leave by themselves or with a tap. */
@Composable
fun NoticeHost(notices: Notices, modifier: Modifier = Modifier) {
    val shown by notices.shown.collectAsState()
    Column(modifier.widthIn(max = 480.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        shown.forEach { notice -> key(notice.id) { NoticeCard(notice) { notices.dismiss(notice.id) } } }
    }
}

@Composable
private fun NoticeCard(notice: Notice, onDismiss: () -> Unit) {
    LaunchedEffect(Unit) {
        delay(notice.kind.showMs)
        onDismiss()
    }
    val color = when (notice.kind) {
        NoticeKind.SUCCESS -> Swarm.Green
        NoticeKind.WARNING -> Swarm.AccentHot
        NoticeKind.ERROR -> Swarm.Error
    }
    val shape = RoundedCornerShape(12.dp)
    Row(
        Modifier.fillMaxWidth().clip(shape).background(Swarm.SurfaceMuted).border(1.dp, color, shape)
            .clickable(onClickLabel = "Dismiss", onClick = onDismiss)
            .heightIn(min = TOUCH_TARGET).padding(horizontal = 16.dp, vertical = 12.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(notice.message, style = MaterialTheme.typography.bodyMedium)
    }
}
