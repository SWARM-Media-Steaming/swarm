package app.swarm.tv.app.ui.components

import androidx.compose.foundation.BorderStroke
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.dp
import androidx.tv.material3.Border
import androidx.tv.material3.ButtonDefaults
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmAccentHot
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmSurface
import app.swarm.tv.app.ui.theme.SwarmText

/** Shared D-pad interaction colors for every conventional action button. */
@Composable
fun swarmActionButtonColors() = ButtonDefaults.colors(
    containerColor = Color.White,
    contentColor = Color(0xFF04263A),
    focusedContainerColor = SwarmAccent,
    focusedContentColor = Color(0xFF04263A),
    pressedContainerColor = SwarmAccentHot,
    pressedContentColor = Color(0xFF241A00),
    disabledContainerColor = SwarmMuted.copy(alpha = 0.45f),
    disabledContentColor = Color(0xFF101828).copy(alpha = 0.65f),
)

/** Quieter pause-screen controls (transport glyphs, picker icons, report).
 * Same focus and press colors as [swarmActionButtonColors]. The rest state is
 * a mostly opaque dark surface (paired with [swarmQuietButtonBorder]) so the
 * controls stay legible over bright paused frames (#537 follow-up). */
@Composable
fun swarmQuietButtonColors() = ButtonDefaults.colors(
    containerColor = SwarmSurface.copy(alpha = 0.86f),
    contentColor = SwarmText,
    focusedContainerColor = SwarmAccent,
    focusedContentColor = Color(0xFF04263A),
    pressedContainerColor = SwarmAccentHot,
    pressedContentColor = Color(0xFF241A00),
    disabledContainerColor = SwarmSurface.copy(alpha = 0.6f),
    disabledContentColor = SwarmMuted.copy(alpha = 0.6f),
)

/** Light outline for [swarmQuietButtonColors] buttons so their edge reads
 * against both dark and bright video; focus swaps it for the accent ring. */
@Composable
fun swarmQuietButtonBorder(shape: Shape) = ButtonDefaults.border(
    border = Border(BorderStroke(1.dp, SwarmText.copy(alpha = 0.32f)), shape = shape),
    focusedBorder = Border(BorderStroke(2.dp, SwarmText), shape = shape),
    pressedBorder = Border(BorderStroke(2.dp, SwarmAccentHot), shape = shape),
    disabledBorder = Border(BorderStroke(1.dp, SwarmMuted.copy(alpha = 0.2f)), shape = shape),
)
