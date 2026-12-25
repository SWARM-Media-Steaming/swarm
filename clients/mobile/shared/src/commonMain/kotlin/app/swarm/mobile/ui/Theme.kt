/** The SWARM look: the same palette and backdrop as every other SWARM app. Dark only. */
package app.swarm.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object Swarm {
    val Background = Color(0xFF101828)
    val Surface = Color(0xFF151F32)
    val SurfaceMuted = Color(0xFF1F2A44)
    val Border = Color(0xFF31405F)
    val Accent = Color(0xFF00C2FF)

    /** The mascot's gold: what is being pressed. */
    val AccentHot = Color(0xFFF5C451)
    val Error = Color(0xFFFF5D7A)
    val Like = Color(0xFFFF4D67)
    val Green = Color(0xFF34D399)
    val Text = Color(0xFFECF6FF)
    val Muted = Color(0xFF9FB0C9)

    val OnWhite = Background
    val OnAccent = Color(0xFF04263A)
    val OnAccentHot = Color(0xFF241A00)
}

private val colors = darkColorScheme(
    primary = Swarm.Accent,
    onPrimary = Swarm.OnAccent,
    primaryContainer = Swarm.SurfaceMuted,
    onPrimaryContainer = Swarm.Text,
    secondary = Swarm.AccentHot,
    onSecondary = Swarm.OnAccentHot,
    secondaryContainer = Swarm.SurfaceMuted,
    onSecondaryContainer = Swarm.Text,
    background = Swarm.Background,
    onBackground = Swarm.Text,
    surface = Swarm.Surface,
    onSurface = Swarm.Text,
    surfaceVariant = Swarm.SurfaceMuted,
    onSurfaceVariant = Swarm.Muted,
    surfaceContainerLowest = Swarm.Background,
    surfaceContainerLow = Swarm.Surface,
    surfaceContainer = Swarm.Surface,
    surfaceContainerHigh = Swarm.Surface,
    surfaceContainerHighest = Swarm.SurfaceMuted,
    outline = Swarm.Border,
    outlineVariant = Swarm.Border,
    error = Swarm.Error,
    onError = Swarm.Background,
)

private val type = Typography().run {
    copy(
        headlineMedium = headlineMedium.copy(fontWeight = FontWeight.Black, fontSize = 26.sp, lineHeight = 32.sp),
        titleLarge = titleLarge.copy(fontWeight = FontWeight.Bold, fontSize = 20.sp, lineHeight = 26.sp),
        titleMedium = titleMedium.copy(fontWeight = FontWeight.SemiBold),
        labelLarge = labelLarge.copy(fontWeight = FontWeight.Bold),
    )
}

@Composable
fun SwarmTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = colors, typography = type) {
        CompositionLocalProvider(LocalContentColor provides Swarm.Text, content = content)
    }
}

/** A hint of cyan in one corner and gold in the other, behind everything. */
@Composable
fun Backdrop(modifier: Modifier = Modifier, content: @Composable BoxScope.() -> Unit) {
    Box(
        modifier
            .background(Swarm.Background)
            .background(
                Brush.linearGradient(
                    0.0f to Swarm.Accent.copy(alpha = 0.11f),
                    0.30f to Color.Transparent,
                    0.72f to Color.Transparent,
                    1.0f to Swarm.AccentHot.copy(alpha = 0.08f),
                ),
            ),
        content = content,
    )
}
