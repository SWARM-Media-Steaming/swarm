package app.swarm.tv.app.ui.components

import androidx.compose.foundation.layout.RowScope
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.tv.material3.Button

/**
 * The only button on a full screen, selected as soon as the screen opens.
 *
 * With a remote, Android selects a new screen's only button by itself, before
 * the button can notice and draw its highlight. Refusing that first selection
 * leaves it to the request below, which the button does notice.
 */
@Composable
fun OnlyButton(onClick: () -> Unit, modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) {
    val focus = remember { FocusRequester() }
    var ready by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        ready = true
        focus.requestFocus()
    }
    Button(
        onClick = onClick,
        modifier = modifier.focusRequester(focus).focusProperties { if (!ready) canFocus = false },
        colors = swarmActionButtonColors(),
        content = content,
    )
}
