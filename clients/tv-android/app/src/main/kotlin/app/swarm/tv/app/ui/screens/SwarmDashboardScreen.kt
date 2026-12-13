/** The TV client's SWARM home screen: My Servers, and the controls to add or remove one. */
package app.swarm.tv.app.ui.screens

import android.app.Activity
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.tv.material3.Button
import androidx.tv.material3.Border
import androidx.tv.material3.Card
import androidx.tv.material3.CardDefaults
import app.swarm.tv.app.data.LanPairingActivation
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.isMediaServer
import app.swarm.tv.app.data.normalizeFingerprint
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.components.TvOutlinedTextField
import app.swarm.tv.app.ui.components.swarmActionButtonColors
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmAccentHot
import app.swarm.tv.app.ui.theme.SwarmError
import app.swarm.tv.app.ui.theme.SwarmGreen
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmBorder
import app.swarm.tv.app.ui.theme.SwarmSurface
import app.swarm.tv.app.ui.theme.SwarmSurfaceMuted
import app.swarm.tv.app.ui.theme.SwarmText
import app.swarm.tv.core.rest.SwarmDevice

@Composable
fun SwarmDashboardScreen(
    connectionSetup: Boolean,
    devices: List<SwarmDevice>,
    lanServers: List<LanServer>,
    pairedLanServers: List<LanServer>,
    pairedLanFingerprints: Set<String>,
    disconnectedServerFingerprints: Set<String>,
    unreachableServerFingerprints: Set<String>,
    lanPairingBusy: Boolean,
    lanPairingActivation: LanPairingActivation?,
    lanError: String?,
    manualLanServer: LanServer?,
    deviceName: String,
    joinServerError: String?,
    serviceUnreachable: Boolean = false,
    onBrowseCatalog: () -> Unit,
    onOpenSettings: () -> Unit,
    onAddServer: () -> Unit,
    onConnectLan: (LanServer, String) -> Unit,
    onStartLanPairing: (LanServer, String) -> Unit,
    onCancelLanPairing: () -> Unit,
    onFetchManualServer: (String) -> Unit,
    onClearManualServer: () -> Unit,
    onDisconnectServer: (fingerprint: String) -> Unit,
    onReconnectServer: (fingerprint: String) -> Unit,
    onRemoveServer: (fingerprint: String) -> Unit,
    onBackToBrowse: () -> Unit,
    onTryDemo: (() -> Unit)? = null,
) {
    val initialActionFocusRequester = remember { FocusRequester() }
    val firstServerFocusRequester = remember { FocusRequester() }
    var showExitConfirm by remember { mutableStateOf(false) }
    /** A server that still has to approve this TV. */
    var selectedLanServer by remember { mutableStateOf<LanServer?>(null) }
    var selectedServerFingerprint by remember { mutableStateOf<String?>(null) }
    var removingServer by remember { mutableStateOf<MyServerRow?>(null) }
    var showAddServer by remember { mutableStateOf(false) }
    var showManualEntry by remember { mutableStateOf(false) }
    val activity = LocalContext.current as? Activity
    val myServers = myServerRows(
        devices,
        lanServers,
        pairedLanServers,
        disconnectedServerFingerprints,
        unreachableServerFingerprints,
    )
    val nearbyServers = nearbyServers(lanServers, myServers)
    val selectedServer = myServers.firstOrNull { it.fingerprint == selectedServerFingerprint }
    val modalOpen = showExitConfirm || selectedServer != null || removingServer != null ||
        selectedLanServer != null || showAddServer || showManualEntry
    val hasConnectedServer = devices.any {
        it.isMediaServer() && it.online && normalizeFingerprint(it.certFingerprint) !in disconnectedServerFingerprints
    }
    val browse = browseAction(hasConnectedServer, myServers)
    val hasServerRows = myServers.isNotEmpty() || nearbyServers.isNotEmpty()
    val downToFirstServer = if (hasServerRows) {
        Modifier.focusProperties { down = firstServerFocusRequester }
    } else {
        Modifier
    }

    LaunchedEffect(modalOpen) {
        if (!modalOpen) initialActionFocusRequester.requestFocus()
    }
    LaunchedEffect(pairedLanFingerprints, selectedLanServer?.certFingerprint) {
        val selected = selectedLanServer ?: return@LaunchedEffect
        if (normalizeFingerprint(selected.certFingerprint) in pairedLanFingerprints) {
            selectedLanServer = null
        }
    }
    LaunchedEffect(selectedServer == null) {
        if (selectedServer == null) selectedServerFingerprint = null
    }
    // A manually entered server drops straight into the normal pairing
    // overlay: selecting it and starting pairing, same as tapping a
    // discovered row.
    LaunchedEffect(manualLanServer) {
        manualLanServer?.let {
            selectedLanServer = it
            showManualEntry = false
            onClearManualServer()
            onStartLanPairing(it, deviceName)
        }
    }
    BackHandler(enabled = !modalOpen) {
        if (hasConnectedServer) onBackToBrowse() else showExitConfirm = true
    }

    Box(modifier = Modifier.fillMaxSize()) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(40.dp)
                .focusProperties { canFocus = !modalOpen },
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column {
                    Text("SWARM", color = SwarmAccent, fontSize = 22.sp, fontWeight = FontWeight.Black)
                    Text(
                        if (connectionSetup) "Connect a media server" else "My Servers",
                        color = SwarmText,
                        fontSize = 16.sp,
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    // Sits next to "Browse library" on the main SWARM page for
                    // every connection kind (including a LAN-only session) —
                    // this is the one entry point to the STUN activation flow
                    // (#158).
                    Button(
                        onClick = {
                            showAddServer = true
                        },
                        modifier = downToFirstServer
                            .then(
                                if (connectionSetup) Modifier.focusRequester(initialActionFocusRequester) else Modifier,
                            )
                            .testTag(UatTestTags.DASHBOARD_ADD_SERVER_BUTTON),
                        colors = swarmActionButtonColors(),
                    ) { Text("Add Server") }
                    Button(
                        onClick = {
                            when (browse) {
                                is BrowseAction.OpenCatalog -> onBrowseCatalog()
                                // Found and paired but not connected yet: connect, which
                                // opens the catalog itself once it succeeds.
                                is BrowseAction.ConnectFirst -> onConnectLan(browse.server, deviceName)
                                BrowseAction.Unavailable -> Unit
                            }
                        },
                        enabled = browse != BrowseAction.Unavailable,
                        modifier = downToFirstServer.then(
                            if (!connectionSetup) Modifier.focusRequester(initialActionFocusRequester) else Modifier,
                        ).testTag(UatTestTags.DASHBOARD_BROWSE_BUTTON),
                        colors = swarmActionButtonColors(),
                    ) { Text("Browse library") }
                    Button(
                        onClick = onOpenSettings,
                        modifier = downToFirstServer.testTag(UatTestTags.DASHBOARD_SETTINGS_BUTTON),
                        colors = swarmActionButtonColors(),
                    ) { Text("Settings") }
                }
            }
            Spacer(Modifier.height(24.dp))

            if (connectionSetup) {
                Text(
                    "Connect through SWARM for access away from home, or select a media server found on this network.",
                    color = SwarmMuted,
                    fontSize = 14.sp,
                )
                Spacer(Modifier.height(18.dp))
            }
            joinServerError?.let {
                Text(it, color = SwarmError, fontSize = 12.sp)
                Spacer(Modifier.height(12.dp))
            }

            LazyColumn(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (!connectionSetup || myServers.isNotEmpty()) {
                    item {
                        Text("My Servers (${myServers.size})", color = SwarmMuted, fontSize = 14.sp)
                    }
                    myServersMessage(myServers.isNotEmpty(), serviceUnreachable)?.let { message ->
                        item {
                            Text(
                                message,
                                color = if (serviceUnreachable) SwarmError else SwarmMuted,
                                fontSize = 14.sp,
                            )
                        }
                    }
                    itemsIndexed(myServers, key = { _, server -> "server-${server.fingerprint}" }) { index, server ->
                        ServerRow(
                            modifier = Modifier
                                .then(if (index == 0) Modifier.focusRequester(firstServerFocusRequester) else Modifier)
                                .testTag(UatTestTags.MY_SERVER_PREFIX + server.fingerprint),
                            name = server.name,
                            subtitle = serverSubtitle(server),
                            onLan = server.onLan,
                            status = server.status,
                            onClick = { selectedServerFingerprint = server.fingerprint },
                        )
                    }
                    item { Spacer(Modifier.height(14.dp)) }
                }
                item {
                    Text("Found on this network (${nearbyServers.size})", color = SwarmMuted, fontSize = 14.sp)
                }
                if (lanError != null && selectedLanServer == null) {
                    item { Text(lanError, color = SwarmError, fontSize = 12.sp) }
                }
                if (lanPairingBusy && selectedLanServer == null && lanError == null) {
                    item { Text("Connecting…", color = SwarmMuted, fontSize = 12.sp) }
                }
                item {
                    // Unicast fallback for when multicast announcements can't
                    // be seen (VPN, filtered Wi-Fi): same pairing flow, the
                    // server is just named by address instead of discovered.
                    Button(
                        onClick = { showManualEntry = true },
                        modifier = Modifier.testTag(UatTestTags.MANUAL_ENTRY_BUTTON),
                        colors = swarmActionButtonColors(),
                    ) { Text("Enter IP address") }
                }
                if (nearbyServers.isEmpty()) {
                    item {
                        Text(
                            if (myServers.any { it.onLan }) {
                                "No other media servers found on this network."
                            } else {
                                "No media servers found on this network."
                            },
                            color = SwarmMuted,
                            fontSize = 14.sp,
                        )
                    }
                } else {
                    itemsIndexed(nearbyServers, key = { _, server -> "nearby-${server.certFingerprint}" }) { index, server ->
                        ServerRow(
                            modifier = if (myServers.isEmpty() && index == 0) {
                                Modifier.focusRequester(firstServerFocusRequester)
                            } else {
                                Modifier
                            },
                            name = server.name,
                            subtitle = "Select to show an approval code on this TV",
                            onLan = true,
                            status = null,
                            onClick = {
                                if (!lanPairingBusy) {
                                    selectedLanServer = server
                                    onStartLanPairing(server, deviceName)
                                }
                            },
                        )
                    }
                }
            }
            if (onTryDemo != null) {
                Spacer(Modifier.height(12.dp))
                Button(
                    onClick = onTryDemo,
                    enabled = !lanPairingBusy,
                    colors = swarmActionButtonColors(),
                ) { Text("Try the demo server") }
            }
        }

        selectedLanServer?.let { server ->
            LanPairingOverlay(
                server = server,
                activation = lanPairingActivation?.takeIf {
                    normalizeFingerprint(it.serverFingerprint) == normalizeFingerprint(server.certFingerprint)
                },
                busy = lanPairingBusy,
                error = lanError,
                onRetry = { onStartLanPairing(server, deviceName) },
                onDismiss = {
                    onCancelLanPairing()
                    selectedLanServer = null
                },
            )
        }

        selectedServer?.let { server ->
            ServerActionOverlay(
                server = server,
                busy = lanPairingBusy,
                onConnect = {
                    server.lan?.let { onConnectLan(it, deviceName) }
                    selectedServerFingerprint = null
                },
                onReconnect = {
                    onReconnectServer(server.fingerprint)
                    selectedServerFingerprint = null
                },
                onDisconnect = {
                    onDisconnectServer(server.fingerprint)
                    selectedServerFingerprint = null
                },
                onRemove = {
                    removingServer = server
                    selectedServerFingerprint = null
                },
                onDismiss = { selectedServerFingerprint = null },
            )
        }

        removingServer?.let { server ->
            RemoveServerOverlay(
                name = server.name,
                onRemove = {
                    onRemoveServer(server.fingerprint)
                    removingServer = null
                },
                onDismiss = { removingServer = null },
            )
        }

        if (showAddServer) {
            AddServerOverlay(
                onAdd = {
                    showAddServer = false
                    onAddServer()
                },
                onDismiss = {
                    showAddServer = false
                },
            )
        }

        if (showManualEntry) {
            ManualServerEntryOverlay(
                busy = lanPairingBusy,
                error = lanError?.takeIf { selectedLanServer == null },
                onSubmit = { onFetchManualServer(it) },
                onDismiss = { showManualEntry = false },
            )
        }

        if (showExitConfirm) {
            ExitConfirmOverlay(
                onConfirmExit = { activity?.finish() },
                onDismiss = { showExitConfirm = false },
            )
        }
    }
}

@Composable
private fun ServerRow(
    name: String,
    subtitle: String,
    onLan: Boolean,
    status: ServerStatus?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val cardShape = RoundedCornerShape(10.dp)
    Card(
        onClick = onClick,
        modifier = modifier.fillMaxWidth(),
        shape = CardDefaults.shape(cardShape, cardShape, cardShape),
        colors = CardDefaults.colors(containerColor = SwarmSurface, focusedContainerColor = SwarmSurfaceMuted),
        scale = CardDefaults.scale(scale = 1f, focusedScale = 1.02f, pressedScale = 1.01f),
        border = CardDefaults.border(
            border = Border(BorderStroke(1.dp, SwarmBorder), shape = cardShape),
            focusedBorder = Border(BorderStroke(3.dp, SwarmAccent), shape = cardShape),
            pressedBorder = Border(BorderStroke(3.dp, SwarmAccentHot), shape = cardShape),
        ),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Column {
                Text(name, color = SwarmText, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
                Text(subtitle, color = SwarmMuted, fontSize = 12.sp)
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (onLan) Badge("LAN", SwarmAccent)
                status?.let {
                    Badge(
                        text = it.label,
                        color = if (it == ServerStatus.CONNECTED) SwarmGreen else SwarmMuted,
                    )
                }
            }
        }
    }
}

/** Where one of My Servers stands. "Found on the network" and "connected"
 * used to share one word, so a server this TV could see but had no session
 * with was labelled connected right next to a greyed-out Browse button. */
internal enum class ServerStatus(val label: String) {
    CONNECTED("connected"),
    AVAILABLE("available"),

    /** Said to be running, but this TV's last attempt to reach it failed. */
    UNREACHABLE("unreachable"),
    OFFLINE("offline"),
    DISCONNECTED("disconnected"),
}

/** One entry in My Servers: a server that approved this TV, whether or not it
 * can be reached right now. */
internal data class MyServerRow(
    val fingerprint: String,
    val name: String,
    val status: ServerStatus,
    /** Where to connect to it on this network: its current address, or the last known one. */
    val lan: LanServer?,
    /** It is on this network right now. */
    val onLan: Boolean,
)

/** Every server this TV uses, once each, however it was approved. */
internal fun myServerRows(
    devices: List<SwarmDevice>,
    discovered: List<LanServer>,
    paired: List<LanServer>,
    disconnected: Set<String>,
    unreachable: Set<String>,
): List<MyServerRow> {
    val servers = devices.filter { it.isMediaServer() }.associateBy { normalizeFingerprint(it.certFingerprint) }
    val found = discovered.associateBy { normalizeFingerprint(it.certFingerprint) }
    val saved = paired.associateBy { normalizeFingerprint(it.certFingerprint) }
    return (servers.keys + saved.keys).map { fingerprint ->
        val device = servers[fingerprint]
        val lan = found[fingerprint] ?: saved[fingerprint]
        MyServerRow(
            fingerprint = fingerprint,
            name = device?.name ?: lan?.name.orEmpty(),
            status = when {
                fingerprint in disconnected -> ServerStatus.DISCONNECTED
                device?.online == true ->
                    if (fingerprint in unreachable) ServerStatus.UNREACHABLE else ServerStatus.CONNECTED
                fingerprint in found -> ServerStatus.AVAILABLE
                else -> ServerStatus.OFFLINE
            },
            lan = lan,
            onLan = fingerprint in found,
        )
    }
}

/** Servers on this network that haven't approved this TV. */
internal fun nearbyServers(discovered: List<LanServer>, mine: List<MyServerRow>): List<LanServer> {
    val known = mine.mapTo(mutableSetOf()) { it.fingerprint }
    return discovered
        .distinctBy { normalizeFingerprint(it.certFingerprint) }
        .filterNot { normalizeFingerprint(it.certFingerprint) in known }
}

/** The line under the My Servers heading, if it needs one. The SWARM service
 * being down and having no server yet are different problems with different
 * fixes, so they get their own words. */
internal fun myServersMessage(hasServers: Boolean, serviceUnreachable: Boolean): String? = when {
    serviceUnreachable && hasServers ->
        "Can't reach the SWARM service right now, so servers on other networks may be missing or offline."
    serviceUnreachable -> "Can't reach the SWARM service right now. Servers found on this network are listed below."
    hasServers -> null
    else -> "No servers yet. Select Add Server to connect one."
}

internal fun serverSubtitle(server: MyServerRow): String = when (server.status) {
    ServerStatus.CONNECTED -> if (server.onLan) "Connected on your network" else "Connected"
    ServerStatus.AVAILABLE -> "Found on your network. Select to connect."
    ServerStatus.UNREACHABLE -> "This TV can't reach it right now"
    ServerStatus.OFFLINE -> "Offline right now"
    ServerStatus.DISCONNECTED -> "Disconnected from this TV"
}

/** What "Browse library" does. */
internal sealed interface BrowseAction {
    /** A server is already connected: open its catalog. */
    data object OpenCatalog : BrowseAction
    /** No session yet, but a paired server is right there: connect to it (which then opens the catalog). */
    data class ConnectFirst(val server: LanServer) : BrowseAction
    data object Unavailable : BrowseAction
}

/** Browse used to be enabled only when a session already existed, so a paired
 * server the TV could plainly see left it greyed out with nothing to press
 * except a row's Connect button. A found, paired, not-disconnected server is
 * enough to make it work. */
internal fun browseAction(hasConnectedServer: Boolean, servers: List<MyServerRow>): BrowseAction {
    if (hasConnectedServer) return BrowseAction.OpenCatalog
    val candidate = servers.firstOrNull { it.status == ServerStatus.AVAILABLE }?.lan
    return candidate?.let { BrowseAction.ConnectFirst(it) } ?: BrowseAction.Unavailable
}

@Composable
private fun AddServerOverlay(
    onAdd: () -> Unit,
    onDismiss: () -> Unit,
) {
    BackHandler(onBack = onDismiss)
    val actionFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { actionFocusRequester.requestFocus() }

    ModalSurface {
        Text("Add Server", color = SwarmText, fontSize = 20.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(6.dp))
        Text("This TV will show a temporary code. Enter it under My Devices in the media server app to approve this TV. Servers you already use stay connected.", color = SwarmMuted, fontSize = 13.sp)
        Spacer(Modifier.height(14.dp))
        Button(
            onClick = onAdd,
            modifier = Modifier
                .focusRequester(actionFocusRequester)
                .testTag(UatTestTags.ADD_SERVER_START_BUTTON),
            colors = swarmActionButtonColors(),
        ) {
            Text("Show activation code", fontWeight = FontWeight.Bold)
        }
    }
}

@Composable
private fun ManualServerEntryOverlay(
    busy: Boolean,
    error: String?,
    onSubmit: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    var address by remember { mutableStateOf("") }
    BackHandler(onBack = onDismiss)
    val actionFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { actionFocusRequester.requestFocus() }

    ModalSurface {
        Text("Enter server IP address", color = SwarmText, fontSize = 20.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(6.dp))
        Text("When this TV can't discover the server on its own, type its address directly (for example 192.168.0.126).", color = SwarmMuted, fontSize = 13.sp)
        Spacer(Modifier.height(14.dp))
        TvOutlinedTextField(
            value = address,
            onValueChange = { address = it },
            placeholder = { Text("192.168.0.126") },
            onSubmit = { if (address.isNotBlank() && !busy) onSubmit(address) },
            modifier = Modifier.testTag(UatTestTags.MANUAL_ENTRY_FIELD),
        )
        error?.let {
            Spacer(Modifier.height(8.dp))
            Text(it, color = SwarmError, fontSize = 12.sp)
        }
        Spacer(Modifier.height(14.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Button(
                onClick = { if (address.isNotBlank()) onSubmit(address) },
                enabled = !busy,
                modifier = Modifier
                    .focusRequester(actionFocusRequester)
                    .testTag(UatTestTags.MANUAL_ENTRY_SUBMIT_BUTTON),
                colors = swarmActionButtonColors(),
            ) {
                Text(if (busy) "Looking…" else "Connect", fontWeight = FontWeight.Bold)
            }
            Button(onClick = onDismiss, colors = swarmActionButtonColors()) { Text("Cancel") }
        }
    }
}

@Composable
private fun Badge(text: String, color: Color) {
    Row(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(color.copy(alpha = 0.18f))
            .padding(horizontal = 10.dp, vertical = 4.dp),
    ) {
        Text(text, color = color, fontSize = 12.sp)
    }
}

@Composable
private fun ServerActionOverlay(
    server: MyServerRow,
    busy: Boolean,
    onConnect: () -> Unit,
    onReconnect: () -> Unit,
    onDisconnect: () -> Unit,
    onRemove: () -> Unit,
    onDismiss: () -> Unit,
) {
    BackHandler(onBack = onDismiss)
    val actionFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { actionFocusRequester.requestFocus() }
    val disconnected = server.status == ServerStatus.DISCONNECTED
    val canConnect = disconnected || (server.status != ServerStatus.CONNECTED && server.lan != null)

    ModalSurface {
        Column(
            modifier = Modifier.testTag(UatTestTags.LAN_SERVER_MODAL),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(server.name, color = SwarmText, fontSize = 20.sp, fontWeight = FontWeight.Black)
            Spacer(Modifier.height(6.dp))
            Text(serverSubtitle(server), color = SwarmMuted, fontSize = 13.sp)
            Spacer(Modifier.height(20.dp))
            if (canConnect) {
                Button(
                    onClick = {
                        if (disconnected) onReconnect() else if (!busy) onConnect()
                    },
                    modifier = Modifier
                        .focusRequester(actionFocusRequester)
                        .testTag(UatTestTags.LAN_SERVER_CONNECT_BUTTON),
                    colors = swarmActionButtonColors(),
                ) {
                    Text(if (disconnected) "Reconnect" else "Connect", fontWeight = FontWeight.Bold)
                }
                Spacer(Modifier.height(10.dp))
            }
            if (!disconnected) {
                Button(
                    onClick = onDisconnect,
                    modifier = Modifier
                        .then(if (canConnect) Modifier else Modifier.focusRequester(actionFocusRequester))
                        .testTag(UatTestTags.LAN_SERVER_DISCONNECT_BUTTON),
                    colors = swarmActionButtonColors(),
                ) {
                    Text("Disconnect", fontWeight = FontWeight.Bold)
                }
                Spacer(Modifier.height(10.dp))
            }
            Button(
                onClick = onRemove,
                modifier = Modifier.testTag(UatTestTags.LAN_SERVER_FORGET_BUTTON),
                colors = swarmActionButtonColors(),
            ) {
                Text("Remove this server", color = SwarmError, fontWeight = FontWeight.Bold)
            }
        }
    }
}

@Composable
private fun RemoveServerOverlay(
    name: String,
    onRemove: () -> Unit,
    onDismiss: () -> Unit,
) {
    BackHandler(onBack = onDismiss)
    val cancelFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { cancelFocusRequester.requestFocus() }

    ModalSurface {
        Text("Remove $name?", color = SwarmText, fontSize = 20.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(8.dp))
        Text(
            "This TV will stop showing its library, and it will have to approve this TV again before you can use it. " +
                "Your other servers are not affected.",
            color = SwarmMuted,
            fontSize = 13.sp,
        )
        Spacer(Modifier.height(20.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Button(
                onClick = onDismiss,
                modifier = Modifier.focusRequester(cancelFocusRequester),
                colors = swarmActionButtonColors(),
            ) {
                Text("Cancel")
            }
            Button(
                onClick = onRemove,
                modifier = Modifier.testTag(UatTestTags.REMOVE_SERVER_CONFIRM_BUTTON),
                colors = swarmActionButtonColors(),
            ) {
                Text("Remove", color = SwarmError, fontWeight = FontWeight.Bold)
            }
        }
    }
}

@Composable
private fun LanPairingOverlay(
    server: LanServer,
    activation: LanPairingActivation?,
    busy: Boolean,
    error: String?,
    onRetry: () -> Unit,
    onDismiss: () -> Unit,
) {
    BackHandler(onBack = onDismiss)
    val actionFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { actionFocusRequester.requestFocus() }

    ModalSurface {
        Text("Pair with ${server.name}", color = SwarmText, fontSize = 20.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(6.dp))
        if (activation == null && busy) {
            Text("Requesting a secure activation code…", color = SwarmMuted, fontSize = 13.sp)
        } else if (activation != null) {
            Text("Enter this code under My Devices in the media server app", color = SwarmMuted, fontSize = 13.sp)
            Spacer(Modifier.height(18.dp))
            Text(
                activation.code.chunked(4).joinToString("  "),
                color = SwarmAccent,
                fontSize = 42.sp,
                fontWeight = FontWeight.Black,
            )
            Spacer(Modifier.height(12.dp))
            Text("Waiting for approval · expires in about five minutes", color = SwarmMuted, fontSize = 12.sp)
        }
        if (error != null) {
            Spacer(Modifier.height(10.dp))
            Text(error, color = SwarmError, fontSize = 12.sp)
        }
        Spacer(Modifier.height(14.dp))
        Button(
            onClick = if (error != null) onRetry else onDismiss,
            modifier = Modifier.focusRequester(actionFocusRequester),
            colors = swarmActionButtonColors(),
        ) {
            Text(if (error != null) "Try again" else "Cancel", fontWeight = FontWeight.Bold)
        }
    }
}

@Composable
private fun ModalSurface(content: @Composable ColumnScope.() -> Unit) {
    Box(
        modifier = Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.85f)),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            modifier = Modifier
                .width(540.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(SwarmSurface)
                .verticalScroll(rememberScrollState())
                .padding(28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            content = content,
        )
    }
}

@Composable
internal fun ExitConfirmOverlay(onConfirmExit: () -> Unit, onDismiss: () -> Unit) {
    BackHandler(onBack = onDismiss)
    val exitFocusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) { exitFocusRequester.requestFocus() }

    ModalSurface {
        Text("Exit app?", color = SwarmText, fontSize = 20.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(8.dp))
        Text("Choose Exit app to close SWARM.", color = SwarmMuted, fontSize = 13.sp)
        Spacer(Modifier.height(20.dp))
        Button(
            onClick = onConfirmExit,
            modifier = Modifier.focusRequester(exitFocusRequester),
            colors = swarmActionButtonColors(),
        ) {
            Text("Exit app", fontWeight = FontWeight.Bold)
        }
    }
}
