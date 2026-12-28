package app.swarm.tv.core.client

import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.ActivationStatus
import kotlinx.coroutines.test.runTest
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.SocketPolicy
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import java.util.concurrent.TimeUnit

class StunApiClientTest {
    private lateinit var server: MockWebServer
    private lateinit var client: StunApiClient

    @BeforeEach
    fun setUp() {
        server = MockWebServer()
        server.start()
        client = StunApiClient(server.url("/").toString())
    }

    @AfterEach
    fun tearDown() {
        server.shutdown()
    }

    private fun sampleDevice() = DeviceRegistration(
        name = "Test Server",
        deviceType = DeviceType.SERVER,
        machineId = "abc123",
        certFingerprint = "ab".repeat(32),
        platform = "test",
        appVersion = "0.1.0",
    )

    @Test
    fun `demo service can enable onboarding and join without a bearer token`() = runTest {
        server.enqueue(MockResponse().setBody("""{"available":true}"""))
        server.enqueue(
            MockResponse().setBody(
                """{"access_token":"demo-token","device_id":"dev-1","swarm":{"id":"sw-1","name":"SWARM Demo"}}""",
            ),
        )
        assertTrue(client.demoAvailability().available)
        assertEquals("SWARM Demo", client.joinDemo(sampleDevice()).swarm.name)
        val availability = server.takeRequest()
        assertEquals("GET", availability.method)
        assertEquals("/api/v1/demo", availability.path)
        assertNull(availability.getHeader("Authorization"))
        val join = server.takeRequest()
        assertEquals("POST", join.method)
        assertEquals("/api/v1/demo/join", join.path)
        assertNull(join.getHeader("Authorization"))
        assertTrue(join.body.readUtf8().startsWith("""{"device":{"""))
    }

    @Test
    fun `demo availability distinguishes false missing and unavailable`() = runTest {
        server.enqueue(MockResponse().setBody("""{"available":false}"""))
        server.enqueue(MockResponse().setResponseCode(404))
        server.enqueue(MockResponse().setResponseCode(500))
        assertFalse(client.demoAvailability().available)
        assertEquals(404, assertThrows<StunClientError.Api> { client.demoAvailability() }.status)
        assertEquals(500, assertThrows<StunClientError.Api> { client.demoAvailability() }.status)
        // Only a JSON boolean counts; a string must not switch on the offer.
        server.enqueue(MockResponse().setBody("""{"available":"true"}"""))
        assertThrows<StunClientError.Decode> { client.demoAvailability() }
    }

    @Test
    fun `stalled demo availability is a network error`() = runTest {
        val shortCalls = OkHttpClient.Builder().callTimeout(250, TimeUnit.MILLISECONDS).build()
        val shortClient = StunApiClient(server.url("/").toString(), shortCalls)
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE))
        assertThrows<StunClientError.Network> { shortClient.demoAvailability() }
    }

    @Test
    fun `demo join surfaces full and rate limited responses`() = runTest {
        for ((status, code) in listOf(503 to "demo_full", 429 to "rate_limited")) {
            server.enqueue(MockResponse().setResponseCode(status).setBody("""{"code":"$code","message":"Demo blocked"}"""))
            val error = assertThrows<StunClientError.Api> { client.joinDemo(sampleDevice()) }
            assertEquals(status, error.status)
            assertEquals(code, error.code)
        }
    }

    @Test
    fun `demo join rejects membership identifiers that could change roster request paths`() = runTest {
        server.enqueue(
            MockResponse().setBody(
                """{"access_token":"demo-token","device_id":"dev-1","swarm":{"id":"../other","name":"SWARM Demo"}}""",
            ),
        )
        assertThrows<StunClientError.Decode> { client.joinDemo(sampleDevice()) }
    }

    @Test
    fun `register device success`() = runTest {
        server.enqueue(
            MockResponse()
                .setResponseCode(201)
                .setBody("""{"access_token":"tok","device_id":"dev-1","swarm":{"id":"sw-1","name":"Home"}}"""),
        )
        val response = client.registerDevice("12345678", sampleDevice())
        assertEquals("tok", response.accessToken)
        assertEquals("Home", response.swarm.name)

        val recorded = server.takeRequest()
        assertEquals("POST", recorded.method)
        assertEquals("/api/v1/devices/register", recorded.path)
        assertTrue(recorded.body.readUtf8().contains("\"cert_fingerprint\""))
    }

    @Test
    fun `register device maps api error and flags unauthorized`() = runTest {
        server.enqueue(
            MockResponse()
                .setResponseCode(401)
                .setBody("""{"code":"unauthorized","message":"join code is invalid, expired, or already used"}"""),
        )
        val error = assertThrows<StunClientError> { client.registerDevice("00000000", sampleDevice()) }
        val apiError = assertInstanceOf(StunClientError.Api::class.java, error)
        assertEquals("unauthorized", apiError.code)
        assertTrue(apiError.isUnauthorized)
    }

    @Test
    fun `create activation posts device and reuses existing bearer token`() = runTest {
        server.enqueue(
            MockResponse()
                .setResponseCode(201)
                .setBody(
                    """{"activation_id":"act-1","code":"12345678","poll_token":"poll-token","access_token":"access-token","expires_at":"2026-08-31T12:00:00Z"}""",
                ),
        )

        val response = client.createActivation(sampleDevice(), "existing-token")
        assertEquals("act-1", response.activationId)
        assertEquals("12345678", response.code)

        val recorded = server.takeRequest()
        assertEquals("POST", recorded.method)
        assertEquals("/api/v1/activations", recorded.path)
        assertEquals("Bearer existing-token", recorded.getHeader("Authorization"))
        assertTrue(recorded.body.readUtf8().contains("\"device\""))
    }

    @Test
    fun `activation status polls with poll token and decodes approval`() = runTest {
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"status":"approved","device_id":"dev-1","swarm":{"id":"sw-1","name":"Home"},"expires_at":"2026-08-31T12:00:00Z"}""",
                ),
        )

        val response = client.activationStatus("act-1", "poll-token")
        assertEquals(ActivationStatus.APPROVED, response.status)
        assertEquals("dev-1", response.deviceId)
        assertEquals("Home", response.swarm?.name)

        val recorded = server.takeRequest()
        assertEquals("GET", recorded.method)
        assertEquals("/api/v1/activations/act-1", recorded.path)
        assertEquals("Bearer poll-token", recorded.getHeader("Authorization"))
    }

    @Test
    fun `swarm devices sends bearer token`() = runTest {
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody("""{"swarm":{"id":"sw-1","name":"Home"},"devices":[]}"""),
        )
        val response = client.swarmDevices("secret-token", "sw-1")
        assertEquals("Home", response.swarm.name)
        assertTrue(response.devices.isEmpty())

        val recorded = server.takeRequest()
        assertEquals("Bearer secret-token", recorded.getHeader("Authorization"))
        assertEquals("/api/v1/swarms/sw-1/devices", recorded.path)
    }

    @Test
    fun `join swarm posts the code with bearer auth`() = runTest {
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"id":"sw-2","name":"Office"}"""))
        val swarm = client.joinSwarm("secret-token", "87654321")
        assertEquals("Office", swarm.name)

        val recorded = server.takeRequest()
        assertEquals("POST", recorded.method)
        assertEquals("/api/v1/swarms/join", recorded.path)
        assertEquals("Bearer secret-token", recorded.getHeader("Authorization"))
        assertTrue(recorded.body.readUtf8().contains("87654321"))
    }

    @Test
    fun `unreachable server is a network error not an api error`() = runTest {
        server.shutdown() // nothing listening
        val error = assertThrows<StunClientError> { client.registerDevice("12345678", sampleDevice()) }
        assertInstanceOf(StunClientError.Network::class.java, error)
        assertFalse(error.isUnauthorized)
    }

    @Test
    fun `an answer that cannot be read is a decode error that does not repeat it`() = runTest {
        val cases = mapOf(
            "not JSON" to "tok-5ecret",
            "a field of another type" to
                """{"activation_id":"a","code":"1","poll_token":"poll-5ecret","access_token":"tok-5ecret","expires_at":{}}""",
            "cut off" to """{"access_token":"tok-5ecret""",
        )
        for ((case, body) in cases) {
            server.enqueue(MockResponse().setResponseCode(200).setBody(body))
            val error = assertThrows<StunClientError.Decode>(case) { client.createActivation(sampleDevice(), null) }
            assertFalse("5ecret" in error.stackTraceToString(), case)
        }
    }
}
