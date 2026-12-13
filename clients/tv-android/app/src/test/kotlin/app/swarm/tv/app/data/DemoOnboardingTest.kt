package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunClientError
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
        assertEquals(DEMO_UNAVAILABLE, demoJoinError(StunClientError.Network("internal detail")))
    }
}
