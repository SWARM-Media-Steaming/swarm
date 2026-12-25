/** Which servers this device can use, and which address to try for each. */
package app.swarm.mobile.connect

import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.app.data.normalizeFingerprint
import app.swarm.tv.app.data.preferDiscoveredLanServer
import app.swarm.tv.core.rest.SwarmDevice

private const val HOME_ONLY = "lan_only"
private const val ROUTE = "connection_route"
private const val ADDRESS = "peer_addr"

val SwarmDevice.fingerprint: String get() = normalizeFingerprint(certFingerprint)
val LanServer.fingerprint: String get() = normalizeFingerprint(certFingerprint)

/** Approved on the home network only, so the SWARM service can't connect us to it from elsewhere. */
val SwarmDevice.homeOnly: Boolean get() = metadata[HOME_ONLY] == "true"
val SwarmDevice.onThisNetwork: Boolean get() = metadata[ROUTE] == "lan"
val SwarmDevice.address: String? get() = metadata[ADDRESS]

/**
 * A server seen on this network is reached at its address here. Anywhere else
 * the address the SWARM service knows is tried, then a connection through the
 * network's own firewall. The certificate, not the address, is what is
 * trusted, so changing route never needs a new code.
 */
fun routeTo(server: SwarmDevice, discovered: List<LanServer>): SwarmDevice {
    val here = discovered.firstOrNull { it.fingerprint == server.fingerprint } ?: return server
    return server.copy(online = true, metadata = server.metadata + here.asSwarmDevice().metadata + (ROUTE to "lan"))
}

/** Every server that approved this device, once each, however it was approved. */
fun usableServers(
    roster: List<RosterServer>,
    homeServers: List<LanServer>,
    discovered: List<LanServer>,
): List<SwarmDevice> {
    val listed = roster.map { routeTo(it.device, discovered) }
    val known = listed.mapTo(hashSetOf()) { it.fingerprint }
    val homeOnly = homeServers.filterNot { it.fingerprint in known }.map { saved ->
        // Off this network the last address is still worth one try: discovery
        // is blocked on some networks that let the connection itself through.
        val server = preferDiscoveredLanServer(saved, discovered).asSwarmDevice().copy(online = false)
        routeTo(server.copy(metadata = server.metadata + (HOME_ONLY to "true")), discovered)
    }
    return listed + homeOnly
}
