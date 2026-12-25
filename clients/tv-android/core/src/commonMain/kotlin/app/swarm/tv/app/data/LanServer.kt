/** A server on the home network: what discovery finds and what pairing needs. */
package app.swarm.tv.app.data

import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.serialization.Serializable

/** A media server resolved from SWARM's DNS-SD advertisement. */
@Serializable
data class LanServer(
    val serviceName: String,
    val name: String,
    val host: String,
    val peerPort: Int,
    val pairingPort: Int,
    val certFingerprint: String,
) {
    fun asSwarmDevice(): SwarmDevice {
        val address = if (host.contains(':')) "[$host]:$peerPort" else "$host:$peerPort"
        return SwarmDevice(
            deviceId = "lan-${certFingerprint.take(16)}",
            name = name,
            deviceType = DeviceType.SERVER,
            certFingerprint = certFingerprint,
            online = true,
            metadata = mapOf("peer_addr" to address, "hostname" to host),
        )
    }
}

/** A SHA-256 certificate fingerprint: exactly 64 lowercase hex digits. */
fun isCertFingerprint(value: String): Boolean = value.length == 64 && value.all { it in '0'..'9' || it in 'a'..'f' }

/** Short-lived LAN approval shown on the device and privately polled afterward. */
data class LanPairingActivation(
    val serverFingerprint: String,
    val code: String,
    val activationId: String,
    val pollToken: String,
    val expiresInSeconds: Long,
    val status: String = "pending",
)

/**
 * Re-resolving a known certificate is an address refresh, not a new pairing.
 * The certificate fingerprint is the server's stable security identity; DHCP
 * addresses and ports are only routing data and may legitimately change.
 */
fun preferDiscoveredLanServer(saved: LanServer, discovered: List<LanServer>): LanServer =
    discovered.firstOrNull {
        it.certFingerprint.trim().lowercase() == saved.certFingerprint.trim().lowercase()
    } ?: saved

/**
 * Parses manual server entry: "192.168.0.126" or "192.168.0.126:8543" (a
 * scheme prefix or trailing path is tolerated and stripped). Returns null
 * when no usable host remains. The port defaults to the server's default
 * peer/pairing port (gui.rs binds 0.0.0.0:8543 unless SWARM_PEER_BIND says
 * otherwise); the `info` reply then reports the authoritative ports, so this
 * default is only the first knock.
 */
fun parseManualServerInput(input: String): Pair<String, Int>? {
    val defaultPort = 8543
    var text = input.trim()
    if (text.isEmpty()) return null
    text = text.substringAfter("://", text).substringBefore("/").trim()
    if (text.isEmpty()) return null
    // "[v6]" or "[v6]:port".
    if (text.startsWith("[")) {
        val close = text.indexOf(']')
        if (close < 0) return null
        val host = text.substring(1, close).trim()
        val rest = text.substring(close + 1).trim()
        val port = if (rest.startsWith(":")) {
            rest.drop(1).toIntOrNull() ?: return null
        } else if (rest.isEmpty()) {
            defaultPort
        } else {
            return null
        }
        if (host.isEmpty() || port !in 1..65535) return null
        return host to port
    }
    // "host", "host:port", or a bare IPv6 literal (no port).
    val firstColon = text.indexOf(':')
    val lastColon = text.lastIndexOf(':')
    if (firstColon >= 0 && firstColon != lastColon) {
        // More than one colon: a bare IPv6 literal, port stays default.
        return text to defaultPort
    }
    if (lastColon < 0) return text to defaultPort
    val host = text.substring(0, lastColon).trim()
    val port = text.substring(lastColon + 1).trim().toIntOrNull() ?: return null
    if (host.isEmpty() || port !in 1..65535) return null
    return host to port
}

/**
 * Asking a home server for approval: this device shows a code, and the
 * owner enters that code in the desktop app. The wire protocol
 * is one JSON line each way (see `docs/PROTOCOL.md`).
 */
interface LanPairing {
    /** Unicast equivalent of discovery, for an address the user typed. */
    suspend fun fetchServerInfo(host: String, port: Int): Result<LanServer>

    suspend fun beginPairing(server: LanServer, deviceName: String, fingerprint: String): Result<LanPairingActivation>

    /** The activation's status: `pending`, `approved` or `expired`. */
    suspend fun pollPairing(server: LanServer, activation: LanPairingActivation): Result<String>
}
