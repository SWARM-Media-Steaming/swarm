package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.ActivationStatus
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmSummary
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ServerCodesTest {
    private val den = LanServer("den", "Den PC", "192.168.1.20", 8543, 8543, "b".repeat(64))
    private val office = LanServer("office", "Office", "192.168.1.21", 8543, 8543, "c".repeat(64))
    private val nearby = MutableStateFlow<List<LanServer>>(emptyList())
    private var signIn: String? = null
    private val approvals = mutableListOf<ServerApproval>()

    private val service = object : CodeService {
        var failure: StunClientError? = null
        /** The service no longer knows this sign-in. */
        var refused: String? = null
        var status = ActivationStatus.PENDING
        val askedAs = mutableListOf<String?>()

        override suspend fun createActivation(device: DeviceRegistration, accessToken: String?): CreateActivationResponse {
            failure?.let { throw it }
            if (accessToken != null && accessToken == refused) throw StunClientError.Api(401, "unauthorized", "")
            askedAs += accessToken
            val id = "${askedAs.size}"
            return CreateActivationResponse(id, id.repeat(8), "poll", "new", "2030-01-01T00:00:00Z")
        }

        override suspend fun activationStatus(activationId: String, pollToken: String): ActivationStatusResponse {
            failure?.let { throw it }
            // Only the newest code is still good.
            val answer = if (activationId == "${askedAs.size}") status else ActivationStatus.EXPIRED
            return ActivationStatusResponse(answer, "tv", SwarmSummary("list", "Cabin"), "2030-01-01T00:00:00Z")
        }
    }

    private val pairing = object : LanPairing {
        var status = "pending"
        val asked = mutableListOf<String>()
        val refusing = mutableSetOf<String>()

        override suspend fun fetchServerInfo(host: String, port: Int): Result<LanServer> = error("not used")

        override suspend fun beginPairing(server: LanServer, deviceName: String, fingerprint: String): Result<LanPairingActivation> {
            asked += server.name
            if (server.name in refusing) return Result.failure(Exception("no answer"))
            return Result.success(LanPairingActivation(server.certFingerprint, "99999999", "id", "poll", 300))
        }

        override suspend fun pollPairing(server: LanServer, activation: LanPairingActivation) = Result.success(status)
    }

    private val codes = ServerCodes(
        pairing,
        registration = { DeviceRegistration("TV", DeviceType.CLIENT, "machine", "a".repeat(64), "android-tv", "1") },
        nearby = nearby,
        service = { service },
        accessToken = { signIn },
    )

    private fun TestScope.show() = launch { codes.showUntilApproved { approvals += it } }.also { runCurrent() }

    @Test
    fun `a code is replaced when it runs out, and kept while the screen is away`() = runTest {
        var screen = show()
        assertEquals(ServerCode("11111111"), codes.current.value)

        advanceTimeBy(2_001)
        service.status = ActivationStatus.EXPIRED
        advanceTimeBy(2_000)
        service.status = ActivationStatus.PENDING
        assertEquals(ServerCode("22222222"), codes.current.value)

        screen.cancelAndJoin()
        advanceTimeBy(60_000)
        screen = show()
        assertEquals(ServerCode("22222222"), codes.current.value)

        // Signed in to a server by other means: this code would undo that.
        screen.cancelAndJoin()
        signIn = "mine"
        screen = show()
        assertEquals(ServerCode("33333333"), codes.current.value)
        assertEquals(listOf(null, null, "mine"), service.askedAs)
        screen.cancelAndJoin()
    }

    @Test
    fun `the servers already in use are kept only if the service still knows this device`() = runTest {
        data class Case(val label: String, val signIn: String?, val refused: String?, val token: String, val keepsOthers: Boolean)
        listOf(
            Case("first server", null, null, "new", false),
            Case("another server", "mine", null, "mine", true),
            Case("forgotten device or demo viewer", "mine", "mine", "new", false),
        ).forEach { case ->
            signIn = case.signIn
            service.refused = case.refused
            service.status = ActivationStatus.APPROVED
            approvals.clear()
            val screen = show()
            advanceTimeBy(2_001)
            assertEquals(
                listOf(ServerApproval.ThroughService(case.token, "tv", SwarmSummary("list", "Cabin"), case.keepsOthers)),
                approvals,
                case.label,
            )
            assertEquals(true, screen.isCompleted, case.label)
        }
    }

    @Test
    fun `while the service is out of reach, a server on this network gives the code`() = runTest {
        service.failure = StunClientError.Network("no route")
        val screen = show()
        assertEquals(ServerCode(unavailable = true), codes.current.value)

        // Found a moment later: asked at once, and one that doesn't answer is passed over.
        pairing.refusing += den.name
        nearby.value = listOf(den, office)
        runCurrent()
        assertEquals(listOf("Den PC", "Office"), pairing.asked)
        assertEquals(ServerCode("99999999", "Office"), codes.current.value)

        pairing.status = "approved"
        advanceTimeBy(2_001)
        assertEquals(listOf(ServerApproval.AtHome(office)), approvals)
        assertEquals(true, screen.isCompleted)
    }

    @Test
    fun `a service that comes back is used by itself`() = runTest {
        service.failure = StunClientError.Network("no route")
        val screen = show()
        service.failure = null
        advanceTimeBy(5_001)
        assertEquals(ServerCode("11111111"), codes.current.value)

        // A short outage leaves the code up. A long one doesn't.
        service.failure = StunClientError.Network("no route")
        advanceTimeBy(10_000)
        assertEquals(ServerCode("11111111"), codes.current.value)
        advanceTimeBy(30_000)
        assertEquals(ServerCode(unavailable = true), codes.current.value)
        screen.cancelAndJoin()
    }

    /** The service only gives out so many an hour. */
    @Test
    fun `codes that never work are not asked for without end`() = runTest {
        service.status = ActivationStatus.EXPIRED
        val screen = show()
        advanceTimeBy(3_600_000)
        assertEquals(true, service.askedAs.size < 65, "${service.askedAs.size} codes in an hour")
        screen.cancelAndJoin()
    }

    /** An approval must not be lost, or acted on twice, because the viewer pressed Back just then. */
    @Test
    fun `leaving while the server connects finishes the job once`() = runTest {
        val connected = CompletableDeferred<Unit>()
        service.status = ActivationStatus.APPROVED
        val screen = launch { codes.showUntilApproved { connected.await(); approvals += it } }
        advanceTimeBy(2_001)
        assertEquals(ServerCode(approved = true), codes.current.value)

        screen.cancel()
        service.status = ActivationStatus.PENDING
        val again = show()
        assertEquals(ServerCode("22222222"), codes.current.value)

        connected.complete(Unit)
        runCurrent()
        assertEquals(1, approvals.size)
        assertEquals(ServerCode("22222222"), codes.current.value)
        again.cancelAndJoin()
    }
}
