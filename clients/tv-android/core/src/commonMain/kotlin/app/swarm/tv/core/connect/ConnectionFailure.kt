/** Why a server can't be reached, and how to say so in one plain sentence. */
package app.swarm.tv.core.connect

/** How far the last attempt to reach one server got. Null means "not tried". */
data class ConnectionAttempt(
    /** The server ended the connection because it doesn't accept this device's certificate. */
    val refusedByServer: Boolean = false,
    /** Whether a hole-punch attempt had a signaling session to use. */
    val signalingAvailable: Boolean? = null,
    /** Whether the reflector answered over UDP, so this network lets UDP through. */
    val reflectorAnswered: Boolean? = null,
    /** Whether the server answered our offer, which travels over the SWARM service. */
    val offerAnswered: Boolean? = null,
    /** The service said the server isn't connected to it. */
    val listedOffline: Boolean = false,
    /** The service said this device and the server no longer belong together. */
    val refusedByService: Boolean = false,
    /** The attempt found no network on this device, which its own monitor may not have noticed yet. */
    val deviceOffline: Boolean = false,
)

/** Everything known when a server can't be reached. */
data class ConnectionEvidence(
    /** The device has a usable network of any kind. */
    val online: Boolean,
    /** The SWARM service answered. Null when this server isn't reached through it. */
    val serviceReachable: Boolean? = null,
    /** The service's own view of the server. Null when it wasn't asked. */
    val serverOnline: Boolean? = null,
    /** The service took this device off the server's list. */
    val removed: Boolean = false,
    val attempt: ConnectionAttempt = ConnectionAttempt(),
)

enum class ConnectionFailure {
    DEVICE_OFFLINE,
    SERVICE_DOWN,
    SERVER_OFF,
    /** The service has the server connected, but nothing came back from it. */
    NO_ANSWER,
    NETWORK_BLOCKED,
    NOT_APPROVED,
}

/**
 * The first cause that explains the failure, ordered so the advice is right:
 * a phone with no network knows nothing about the server, and an offer that is
 * never answered (it goes over the service, not UDP) says nothing about what
 * the network does to UDP. A server is only called offline when the service
 * says so, or when there is no service view of it and it stays silent.
 */
fun classifyConnectionFailure(evidence: ConnectionEvidence): ConnectionFailure {
    val attempt = evidence.attempt
    val silent = if (evidence.serverOnline == true) ConnectionFailure.NO_ANSWER else ConnectionFailure.SERVER_OFF
    return when {
        !evidence.online || attempt.deviceOffline -> ConnectionFailure.DEVICE_OFFLINE
        evidence.removed || attempt.refusedByServer || attempt.refusedByService -> ConnectionFailure.NOT_APPROVED
        evidence.serviceReachable == false -> ConnectionFailure.SERVICE_DOWN
        evidence.serverOnline == false || attempt.listedOffline -> ConnectionFailure.SERVER_OFF
        attempt.offerAnswered == false -> silent
        attempt.reflectorAnswered == false || attempt.offerAnswered == true -> ConnectionFailure.NETWORK_BLOCKED
        attempt.signalingAvailable == false && evidence.serviceReachable == true -> ConnectionFailure.SERVICE_DOWN
        else -> silent
    }
}

fun connectionFailureMessage(failure: ConnectionFailure, serverName: String): String = when (failure) {
    ConnectionFailure.DEVICE_OFFLINE -> "You're offline. Check your internet connection."
    ConnectionFailure.SERVICE_DOWN -> "Can't reach the SWARM service. Servers on your home network still work."
    ConnectionFailure.SERVER_OFF ->
        "\"$serverName\" is offline. Check that the computer is on and SWARM Server is running."
    ConnectionFailure.NO_ANSWER -> "\"$serverName\" is online but didn't answer. Try again."
    ConnectionFailure.NETWORK_BLOCKED ->
        "This network is blocking the connection to \"$serverName\". Try Wi-Fi, or turn on automatic " +
            "router setup in SWARM Server on your computer."
    ConnectionFailure.NOT_APPROVED ->
        "\"$serverName\" no longer allows this device. Add it again with a new code."
}

/** Shown on mobile data when [mappingVariesByPort] says hole punching is unlikely to work. */
const val REMOTE_PLAYBACK_MAY_FAIL: String =
    "Your mobile network may block playback from servers away from home. You can still try, or use Wi-Fi."

/**
 * The reflector sees this device's one UDP socket at [publicPorts], one entry
 * per reflector port asked. A network that hands out a different public port
 * for each destination gives the server nowhere predictable to punch to.
 */
fun mappingVariesByPort(publicPorts: List<Int>): Boolean = publicPorts.distinct().size > 1
