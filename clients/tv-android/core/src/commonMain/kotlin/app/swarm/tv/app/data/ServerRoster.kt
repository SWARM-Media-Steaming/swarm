/**
 * The servers this TV can use through SWARM. Each media server keeps its own
 * list of approved devices; this TV is on one list per server that approved
 * it, and its servers are whatever those lists name.
 */
package app.swarm.tv.app.data

import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.serialization.Serializable

fun normalizeFingerprint(fingerprint: String): String = fingerprint.trim().lowercase()

fun SwarmDevice.isMediaServer(): Boolean =
    deviceType == DeviceType.SERVER || deviceType == DeviceType.BOTH

/** A server, and the approved-device lists ([swarmIds]) that led this TV to it. */
@Serializable
data class RosterServer(val device: SwarmDevice, val swarmIds: Set<String>) {
    val fingerprint: String get() = normalizeFingerprint(device.certFingerprint)
}

/** What came back when this TV asked for one of its lists. */
sealed interface RosterFetch {
    data class Loaded(val devices: List<SwarmDevice>) : RosterFetch

    /** The server took this TV off its list. */
    data object Removed : RosterFetch

    data class Failed(val message: String?) : RosterFetch
}

/**
 * One entry per server across every list, matched by certificate. A list that
 * couldn't be fetched keeps the servers it last named, shown as offline, so
 * trouble with one server's list never hides another server.
 */
fun mergeRosters(fetched: Map<String, RosterFetch>, known: List<RosterServer>): List<RosterServer> {
    val merged = linkedMapOf<String, RosterServer>()
    fun add(swarmId: String, device: SwarmDevice) {
        val found = RosterServer(device, setOf(swarmId))
        val existing = merged[found.fingerprint]
        merged[found.fingerprint] = if (existing == null) {
            found
        } else {
            RosterServer(
                device = if (device.online && !existing.device.online) device else existing.device,
                swarmIds = existing.swarmIds + swarmId,
            )
        }
    }
    for ((swarmId, fetch) in fetched) {
        when (fetch) {
            is RosterFetch.Loaded -> fetch.devices.filter(SwarmDevice::isMediaServer).forEach { add(swarmId, it) }
            is RosterFetch.Failed ->
                known.filter { swarmId in it.swarmIds }.forEach { add(swarmId, it.device.copy(online = false)) }
            RosterFetch.Removed -> Unit
        }
    }
    return merged.values.toList()
}

/**
 * The lists to leave so that [fingerprint]'s server is removed and nothing
 * else is. Older installs can hold a list that names several servers; leaving
 * that one would remove the others too, so it is kept.
 */
fun swarmsToLeave(fingerprint: String, servers: List<RosterServer>): Set<String> {
    val (removing, staying) = servers.partition { it.fingerprint == fingerprint }
    val needed = staying.flatMapTo(hashSetOf()) { it.swarmIds }
    return removing.flatMapTo(linkedSetOf()) { it.swarmIds } - needed
}
