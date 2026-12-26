/** Settings, About: what this app is, who to contact, and the credits it owes. */
package app.swarm.tv.app.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.tv.material3.Button
import app.swarm.tv.BuildConfig
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.components.swarmActionButtonColors
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmSurface
import app.swarm.tv.app.ui.theme.SwarmText
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The credit lists the build packages in the app (buildSrc), so they work offline. */
internal enum class CreditsDocument(val title: String, val asset: String, val testTag: String) {
    OPEN_SOURCE("Open-source licences", "credits/open-source.txt", UatTestTags.ABOUT_LICENCES_BUTTON),
    DEMO("Demo credits", "credits/demo-credits.txt", UatTestTags.ABOUT_DEMO_CREDITS_BUTTON),
}

/** Addresses are plain text on purpose: the app does not open a browser. */
@Composable
internal fun AboutPanel(
    focusRequesters: Map<CreditsDocument, FocusRequester>,
    onRead: (CreditsDocument) -> Unit,
) {
    Text("SWARM ${BuildConfig.VERSION_NAME}", color = SwarmText, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
    Spacer(Modifier.height(12.dp))
    listOf(
        "Privacy policy: https://swarm-media.tv/privacy/",
        "Support: support@swarm-media.tv",
        "Free software under the GNU General Public License, version 3 or later.",
        "Source code: https://github.com/SWARM-Media-Steaming/swarm",
    ).forEach {
        Text(it, color = SwarmText, fontSize = 15.sp)
        Spacer(Modifier.height(6.dp))
    }
    Spacer(Modifier.height(10.dp))
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        CreditsDocument.values().forEach { document ->
            Button(
                onClick = { onRead(document) },
                colors = swarmActionButtonColors(),
                modifier = Modifier.focusRequester(focusRequesters.getValue(document)).testTag(document.testTag),
            ) { Text(document.title) }
        }
    }
}

/** A long document the remote scrolls with Up and Down. Back closes it. */
@Composable
internal fun CreditsReader(
    document: CreditsDocument,
    onBack: () -> Unit,
    listState: LazyListState = rememberLazyListState(),
) {
    BackHandler(onBack = onBack)
    val context = LocalContext.current.applicationContext
    val blocks by produceState(emptyList<String>(), document) {
        value = withContext(Dispatchers.IO) {
            creditsBlocks(context.assets.open(document.asset).bufferedReader().use { it.readText() })
        }
    }
    val scope = rememberCoroutineScope()
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }

    Column(modifier = Modifier.fillMaxSize().padding(32.dp)) {
        Text(document.title, color = SwarmAccent, fontSize = 20.sp, fontWeight = FontWeight.Black)
        Text("Press Up or Down to read, Back to return.", color = SwarmMuted, fontSize = 13.sp)
        Spacer(Modifier.height(12.dp))
        LazyColumn(
            state = listState,
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .clip(RoundedCornerShape(16.dp))
                .background(SwarmSurface)
                .border(2.dp, SwarmAccent, RoundedCornerShape(16.dp))
                .padding(horizontal = 24.dp, vertical = 16.dp)
                .testTag(UatTestTags.ABOUT_READER)
                .focusRequester(focus)
                .onPreviewKeyEvent { event ->
                    val direction = when (event.key) {
                        Key.DirectionDown -> 1
                        Key.DirectionUp -> -1
                        else -> return@onPreviewKeyEvent false
                    }
                    if (event.type == KeyEventType.KeyDown) {
                        val page = listState.layoutInfo.viewportSize.height * 0.6f
                        scope.launch { listState.animateScrollBy(direction * page) }
                    }
                    true
                }
                .focusable(),
        ) {
            items(blocks) { block ->
                Text(block, color = SwarmText, fontSize = 16.sp, modifier = Modifier.padding(bottom = 12.dp))
            }
        }
    }
}

/** Paragraphs, cut small enough that a long one is still laid out a piece at a time. */
internal fun creditsBlocks(text: String): List<String> =
    text.replace("\r", "").replace('\u000C', '\n').split(Regex("\n[ \t]*\n"))
        .filter { it.isNotBlank() }
        .flatMap { paragraph -> paragraph.trim('\n').lines().chunked(12) { it.joinToString("\n") } }
