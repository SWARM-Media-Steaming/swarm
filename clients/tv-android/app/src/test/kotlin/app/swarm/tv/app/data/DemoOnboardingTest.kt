package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runTest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

@OptIn(ExperimentalCoroutinesApi::class)
class DemoOnboardingTest {
    @Test
    fun `retries until the newly joined peer trusts the TV`() = runTest {
        var tries = 0
        val catalog = awaitDemoConnection {
            tries += 1
            if (tries == 4) "demo catalog" else null
        }
        assertEquals("demo catalog", catalog)
        assertEquals(4, tries)
        assertEquals(3_000L, currentTime)
    }

    @Test
    fun `the timeout includes an attempted connection that stalls`() = runTest {
        var tries = 0
        val catalog = awaitDemoConnection<String> {
            tries += 1
            delay(if (tries < 3) 5_000 else 60_000)
            null
        }
        assertNull(catalog)
        assertEquals(3, tries)
        assertEquals(35_000L, currentTime)
    }

    @Test
    fun `demo errors use viewer-facing copy`() {
        assertEquals(
            "The demo is busy right now. Try again later.",
            demoJoinError(StunClientError.Api(503, "demo_full", "internal detail")),
        )
        assertEquals(
            "Too many tries. Wait a minute and try again.",
            demoJoinError(StunClientError.Api(429, "rate_limited", "internal detail")),
        )
        assertEquals(DEMO_UNAVAILABLE, demoJoinError(StunClientError.Api(500, "error", "internal detail")))
        // A 429 without the service's own code (a proxy, say) is just "unavailable".
        assertEquals(DEMO_UNAVAILABLE, demoJoinError(StunClientError.Api(429, "unknown", "internal detail")))
        assertEquals(DEMO_UNAVAILABLE, demoJoinError(StunClientError.Network("internal detail")))
    }

    private fun device(id: String, type: DeviceType) =
        SwarmDevice(id, id, type, "ab".repeat(32), online = true)

    @Test
    fun `only a media server that is not this TV is the demo server`() {
        val me = "tv"
        val server = device("server", DeviceType.SERVER)
        val cases = mapOf(
            "the demo's own server" to (listOf(device(me, DeviceType.CLIENT), server) to server),
            "a second server is not trusted" to (listOf(server, device("other", DeviceType.BOTH)) to null),
            "this TV claiming to be a server" to (listOf(device(me, DeviceType.BOTH)) to null),
            "no server yet" to (listOf(device(me, DeviceType.CLIENT)) to null),
            "an empty roster" to (emptyList<SwarmDevice>() to null),
        )
        cases.forEach { (name, case) ->
            assertEquals(case.second, selectDemoServer(case.first, me), name)
        }
    }
}
