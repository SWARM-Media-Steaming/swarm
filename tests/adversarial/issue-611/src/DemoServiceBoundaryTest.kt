package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunApiClient
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.DeviceType
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import java.util.concurrent.TimeUnit

class DemoServiceBoundaryTest {
    @Test
    fun `a JSON string is not a positive availability response`() = runBlocking {
        withDemoResponse("/api/v1/demo", 200, """{"available":"true"}""") { client ->
            val offered = try {
                client.demoAvailability().available
            } catch (_: StunClientError) {
                false
            }
            assertFalse(offered, "Only the JSON boolean true permits the demo offer")
        }
    }

    @Test
    fun `a bare 429 uses the generic demo service failure message`() = runBlocking {
        withDemoResponse("/api/v1/demo/join", 429, "Too Many Requests") { client ->
            val error = assertThrows<StunClientError> {
                client.joinDemo(
                    DeviceRegistration("TV", DeviceType.CLIENT, "test-tv", "ab".repeat(32), "firetv-api25", "1.0"),
                )
            }
            assertEquals("The demo server isn't available right now.", demoJoinError(error))
        }
    }

    private suspend fun withDemoResponse(
        path: String,
        status: Int,
        body: String,
        check: suspend (StunApiClient) -> Unit,
    ) {
        MockWebServer().use { server ->
            server.enqueue(MockResponse().setResponseCode(status).setBody(body))
            check(StunApiClient.forDemo(server.url("/").toString()))
            assertEquals(path, server.takeRequest(1, TimeUnit.SECONDS)?.path)
        }
    }
}
