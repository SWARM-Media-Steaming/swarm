/** The My Servers list: every server that approved this device, and its state. */
package app.swarm.tv.app.ui.screens

import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.isMediaServer
import app.swarm.tv.app.data.normalizeFingerprint
import app.swarm.tv.core.rest.SwarmDevice

/** Where one of My Servers stands. "Found on the network" and "connected"
 * used to share one word, so a server this TV could see but had no session
 * with was labelled connected right next to a greyed-out Browse button. */
enum class ServerStatus(val label: String) {
    CONNECTED("connected"),
    AVAILABLE("available"),

    /** Said to be running, but this TV's last attempt to reach it failed. */
    UNREACHABLE("unreachable"),
    OFFLINE("offline"),
    DISCONNECTED("disconnected"),
}

/** One entry in My Servers: a server that approved this TV, whether or not it
 * can be reached right now. */
data class MyServerRow(
    val fingerprint: String,
    val name: String,
    val status: ServerStatus,
    /** Where to connect to it on this network: its current address, or the last known one. */
    val lan: LanServer?,
    /** It is on this network right now. */
    val onLan: Boolean,
)

/** Every server this TV uses, once each, however it was approved. */
fun myServerRows(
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
fun nearbyServers(discovered: List<LanServer>, mine: List<MyServerRow>): List<LanServer> {
    val known = mine.mapTo(mutableSetOf()) { it.fingerprint }
    return discovered
        .distinctBy { normalizeFingerprint(it.certFingerprint) }
        .filterNot { normalizeFingerprint(it.certFingerprint) in known }
}
