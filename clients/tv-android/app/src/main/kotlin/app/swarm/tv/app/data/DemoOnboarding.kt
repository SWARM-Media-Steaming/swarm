package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeoutOrNull

internal const val DEMO_SERVER_NAME = "SWARM Demo"
internal const val DEMO_UNAVAILABLE = "The demo server isn't available right now."
internal const val DEMO_CONNECTION_FAILED =
    "This network blocks the connection SWARM needs. Try another network."
internal const val DEMO_CONNECTION_TIMEOUT_MS = 35_000L
private const val DEMO_RETRY_DELAY_MS = 1_000L

internal fun demoJoinError(error: StunClientError): String = when {
    error is StunClientError.Api && error.status == 503 && error.code == "demo_full" ->
        "The demo is busy right now. Try again later."
    error is StunClientError.Api && error.status == 429 && error.code == "rate_limited" ->
        "Too many tries. Wait a minute and try again."
    else -> DEMO_UNAVAILABLE
}

/** Roster publication and peer trust can both lag behind the join response. */
internal suspend fun <T : Any> awaitDemoConnection(attempt: suspend () -> T?): T? =
    withTimeoutOrNull(DEMO_CONNECTION_TIMEOUT_MS) {
        var connected = attempt()
        while (connected == null) {
            delay(DEMO_RETRY_DELAY_MS)
            connected = attempt()
        }
        connected
    }

/**
 * The one media server in the demo roster, or null while it is not there yet.
 * This TV's own record is never the server, and a roster with two servers is
 * not trusted at all: the service only lists the demo's own server to a demo
 * TV, so anything else means we cannot tell which one is ours.
 */
internal fun selectDemoServer(roster: List<SwarmDevice>, ownDeviceId: String): SwarmDevice? =
    roster.filter { it.deviceId != ownDeviceId && it.isMediaServer() }.singleOrNull()
