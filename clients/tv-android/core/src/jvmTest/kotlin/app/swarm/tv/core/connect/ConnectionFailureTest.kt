package app.swarm.tv.core.connect

import app.swarm.tv.core.connect.ConnectionFailure.DEVICE_OFFLINE
import app.swarm.tv.core.connect.ConnectionFailure.NETWORK_BLOCKED
import app.swarm.tv.core.connect.ConnectionFailure.NOT_APPROVED
import app.swarm.tv.core.connect.ConnectionFailure.NO_ANSWER
import app.swarm.tv.core.connect.ConnectionFailure.SERVER_OFF
import app.swarm.tv.core.connect.ConnectionFailure.SERVICE_DOWN
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class ConnectionFailureTest {
    private val reached = ConnectionEvidence(online = true, serviceReachable = true, serverOnline = true)

    @Test
    fun `each situation is explained by its own cause`() {
        val cases = listOf(
            Triple("no usable network", ConnectionEvidence(online = false), DEVICE_OFFLINE),
            Triple(
                "no network hides whatever an earlier attempt found",
                reached.copy(online = false, attempt = ConnectionAttempt(offerAnswered = false)),
                DEVICE_OFFLINE,
            ),
            Triple("service does not answer", reached.copy(serviceReachable = false, serverOnline = null), SERVICE_DOWN),
            Triple("service lists the server as offline", reached.copy(serverOnline = false), SERVER_OFF),
            Triple("service can't deliver the offer", reached.with(ConnectionAttempt(listedOffline = true)), SERVER_OFF),
            Triple(
                "a server listed online never answers the offer",
                reached.with(ConnectionAttempt(reflectorAnswered = true, offerAnswered = false)),
                NO_ANSWER,
            ),
            Triple(
                "a silent server is not blamed on UDP being blocked",
                reached.with(ConnectionAttempt(reflectorAnswered = false, offerAnswered = false)),
                NO_ANSWER,
            ),
            Triple(
                "no answer from a server listed offline",
                reached.copy(serverOnline = false).with(ConnectionAttempt(offerAnswered = false)),
                SERVER_OFF,
            ),
            Triple(
                "no answer and nothing known from the service",
                ConnectionEvidence(online = true, attempt = ConnectionAttempt(offerAnswered = false)),
                SERVER_OFF,
            ),
            Triple("nothing learned about a server listed online", reached, NO_ANSWER),
            Triple("UDP is blocked", reached.with(ConnectionAttempt(reflectorAnswered = false)), NETWORK_BLOCKED),
            Triple(
                "server answered but no path opened",
                reached.with(ConnectionAttempt(reflectorAnswered = true, offerAnswered = true)),
                NETWORK_BLOCKED,
            ),
            Triple("server refuses the certificate", reached.with(ConnectionAttempt(refusedByServer = true)), NOT_APPROVED),
            Triple("service refuses the pair", reached.with(ConnectionAttempt(refusedByService = true)), NOT_APPROVED),
            Triple("service removed this device", reached.copy(removed = true, serverOnline = false), NOT_APPROVED),
            Triple("a home server that doesn't answer", ConnectionEvidence(online = true), SERVER_OFF),
        )
        for ((case, evidence, expected) in cases) {
            assertEquals(expected, classifyConnectionFailure(evidence), case)
        }
    }

    @Test
    fun `only a public port that changes with the destination is a warning`() {
        assertEquals(true, mappingVariesByPort(listOf(40_001, 40_002)))
        assertEquals(false, mappingVariesByPort(listOf(40_001, 40_001)))
        // One answer says nothing about how the network treats another destination.
        assertEquals(false, mappingVariesByPort(listOf(40_001)))
        assertEquals(false, mappingVariesByPort(emptyList()))
    }

    private fun ConnectionEvidence.with(attempt: ConnectionAttempt) = copy(attempt = attempt)
}
