package app.swarm.tv.app.ui.components

import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.tv.material3.ButtonDefaults
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmAccentHot
import app.swarm.tv.app.ui.theme.SwarmMuted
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

/** Quieter pause-screen controls (transport glyphs, dropdown pills, report).
 * Same focus and press colors as [swarmActionButtonColors], with a translucent
 * rest state so the paused frame stays visible behind them. */
@Composable
fun swarmQuietButtonColors() = ButtonDefaults.colors(
    containerColor = Color.White.copy(alpha = 0.16f),
    contentColor = SwarmText,
    focusedContainerColor = SwarmAccent,
    focusedContentColor = Color(0xFF04263A),
    pressedContainerColor = SwarmAccentHot,
    pressedContentColor = Color(0xFF241A00),
    disabledContainerColor = SwarmMuted.copy(alpha = 0.35f),
    disabledContentColor = SwarmText.copy(alpha = 0.65f),
)
