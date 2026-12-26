/** Adding a server. Also the whole first screen of a new install. */
package app.swarm.mobile.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.swarm.mobile.AppModel
import app.swarm.mobile.connect.AddRequest
import app.swarm.mobile.connect.AddState
import app.swarm.mobile.resources.Res
import app.swarm.mobile.resources.mascot
import app.swarm.tv.app.data.LanServer
import org.jetbrains.compose.resources.painterResource

const val PRIVACY_POLICY = "https://swarm-media.tv/privacy/"

/** [first]: nothing has been added yet, so there is no page to go back to. */
@Composable
fun AddServerPage(model: AppModel, first: Boolean) {
    val adding by model.adder.state.collectAsState()
    LaunchedEffect(Unit) { model.adder.checkDemo() }
    Column {
        if (!first || adding != null) PageBar("Add Server", { model.back() })
        Box(Modifier.fillMaxSize().verticalScroll(rememberScrollState()), contentAlignment = Alignment.TopCenter) {
            Column(
                Modifier.widthIn(max = 520.dp).fillMaxWidth().padding(horizontal = 20.dp, vertical = 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(20.dp),
            ) {
                when (val state = adding) {
                    null -> Choices(model, first)
                    is AddState.Working -> {
                        Waiting(state.message, Modifier.padding(top = 48.dp))
                        SwarmButton("Cancel", model.adder::cancel, quiet = true)
                    }
                    is AddState.ShowingCode -> Code(state, model.adder::cancel)
                    is AddState.Failed -> {
                        Banner(state.message, Modifier.padding(top = 24.dp), Swarm.Error) {
                            SwarmButton("Try again", model.adder::retry)
                            SwarmButton("Back", model.adder::cancel, quiet = true)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Choices(model: AppModel, first: Boolean) {
    val nearby by model.servers.nearby.collectAsState()
    val network by model.platform.network.state.collectAsState()
    val demo by model.adder.demoAvailable.collectAsState()
    val discoveryProblem by model.platform.discovery.problem.collectAsState()
    if (first) {
        Image(painterResource(Res.drawable.mascot), contentDescription = null, Modifier.size(120.dp))
        Text("Welcome to SWARM", style = MaterialTheme.typography.headlineMedium, textAlign = TextAlign.Center)
        Text(
            "Watch and listen to the library on your own computer. Install SWARM Server there, then add it here.",
            color = Swarm.Muted,
            textAlign = TextAlign.Center,
        )
    }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Heading("On this network")
        when {
            !network.online -> Text("You're offline. Check your internet connection.", color = Swarm.Muted)
            network.mobileData ->
                Text("You're on mobile data. Join your home Wi-Fi to find your server, or use a code.", color = Swarm.Muted)
            discoveryProblem != null -> Text(discoveryProblem.orEmpty(), color = Swarm.Muted)
            nearby.isEmpty() ->
                Text("No new servers found yet. Check that SWARM Server is running on a computer on this Wi-Fi.", color = Swarm.Muted)
            else -> nearby.forEach { server -> NearbyServer(server) { model.addServer(AddRequest.Home(server)) } }
        }
    }
    if (model.platform.service != null) {
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Heading("Anywhere")
            Text("Get a code and enter it in SWARM Server on your computer. This also works away from home.", color = Swarm.Muted)
            SwarmButton("Get a code", { model.addServer(AddRequest.Swarm) }, Modifier.fillMaxWidth())
        }
    }
    AddressEntry { model.addServer(AddRequest.Address(it)) }
    if (demo) {
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Heading("No server yet?")
            SwarmButton("Try the demo server", { model.addServer(AddRequest.Demo) }, Modifier.fillMaxWidth(), quiet = true)
        }
    }
    if (first) {
        val links = LocalUriHandler.current
        TextButton({ links.openUri(PRIVACY_POLICY) }) { Text("Privacy policy", color = Swarm.Muted) }
    }
}

@Composable
private fun NearbyServer(server: LanServer, onClick: () -> Unit) {
    val shape = RoundedCornerShape(12.dp)
    Row(
        Modifier.fillMaxWidth().clip(shape).background(Swarm.Surface).border(1.dp, Swarm.Border, shape)
            .clickable(onClickLabel = "Add this server", role = Role.Button, onClick = onClick)
            .heightIn(min = 60.dp).padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(server.name, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
        Text("Add", color = Swarm.Accent, style = MaterialTheme.typography.labelLarge)
    }
}

@Composable
private fun AddressEntry(onConnect: (String) -> Unit) {
    var open by rememberSaveable { mutableStateOf(false) }
    var address by rememberSaveable { mutableStateOf("") }
    if (!open) {
        TextButton({ open = true }) { Text("Enter IP address") }
        return
    }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Heading("Enter IP address")
        Text("For a server on this network that isn't in the list, such as 192.168.0.126.", color = Swarm.Muted)
        OutlinedTextField(
            address,
            { address = it },
            Modifier.fillMaxWidth(),
            label = { Text("Server IP address") },
            singleLine = true,
            shape = RoundedCornerShape(12.dp),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Go),
            keyboardActions = KeyboardActions(onGo = { onConnect(address) }),
        )
        SwarmButton("Connect", { onConnect(address) }, enabled = address.isNotBlank())
    }
}

/** The code, big enough to read from across a desk. */
@Composable
private fun Code(state: AddState.ShowingCode, onCancel: () -> Unit) {
    Text(
        state.serverName?.let { "Add $it" } ?: "Your code",
        Modifier.padding(top = 24.dp),
        style = MaterialTheme.typography.headlineMedium,
        textAlign = TextAlign.Center,
    )
    Text("On your computer, open SWARM Server and enter this code under My Devices.", color = Swarm.Muted, textAlign = TextAlign.Center)
    val shape = RoundedCornerShape(16.dp)
    Text(
        state.code.chunked(4).joinToString(" "),
        Modifier.clip(shape).background(Swarm.Surface).border(1.dp, Swarm.Accent, shape).padding(horizontal = 24.dp, vertical = 18.dp)
            // Read out digit by digit, not as a number in the millions.
            .semantics {
                contentDescription = state.code.toList().joinToString(" ")
                liveRegion = LiveRegionMode.Polite
            },
        color = Swarm.Accent,
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.Black,
        fontSize = 34.sp,
        lineHeight = 40.sp,
        textAlign = TextAlign.Center,
    )
    Text("Waiting for approval. The code lasts about five minutes.", color = Swarm.Muted, textAlign = TextAlign.Center)
    SwarmButton("Cancel", onCancel, quiet = true)
}
