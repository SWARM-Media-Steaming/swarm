package app.swarm.mobile.connect

import app.swarm.mobile.AppModel
import app.swarm.mobile.data.Membership
import app.swarm.mobile.fakes.CABIN
import app.swarm.mobile.fakes.DEMO
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmSummary
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

@OptIn(ExperimentalCoroutinesApi::class)
class ServersTest {
    private val platform = FakePlatform()

    private suspend fun approvedByCabin() {
        platform.tokens.save("token")
        platform.service.lists["cabin-list"] = listOf(CABIN)
    }

    private fun TestScope.app() = AppModel(platform, backgroundScope, StandardTestDispatcher(testScheduler)).also {
        it.saved.membership.value = Membership("phone", listOf(SwarmSummary("cabin-list", "Cabin")))
        it.saved.roster.value = listOf(RosterServer(CABIN, setOf("cabin-list")))
    }

    @Test
    fun `a server is reached at home when it is here and through its own address when it is not`() {
        val roster = listOf(RosterServer(CABIN, setOf("cabin-list")))
        val cabinHere = STUDIO.copy(name = "Cabin", host = "192.168.1.30", certFingerprint = CABIN.certFingerprint)
        val moved = STUDIO.copy(host = "192.168.1.99")
        data class Case(
            val label: String,
            val servers: List<SwarmDevice>,
            val address: String,
            val onThisNetwork: Boolean,
            val homeOnly: Boolean,
        )
        listOf(
            Case("away", usableServers(roster, emptyList(), emptyList()), "203.0.113.7:8543", onThisNetwork = false, homeOnly = false),
            Case("home", usableServers(roster, emptyList(), listOf(cabinHere)), "192.168.1.30:8543", onThisNetwork = true, homeOnly = false),
            Case("approved both ways", usableServers(roster, listOf(cabinHere), listOf(cabinHere)), "192.168.1.30:8543", onThisNetwork = true, homeOnly = false),
            Case("home only, new address", usableServers(emptyList(), listOf(STUDIO), listOf(moved)), "192.168.1.99:8543", onThisNetwork = true, homeOnly = true),
            Case("home only, not found here", usableServers(emptyList(), listOf(STUDIO), emptyList()), "192.168.1.20:8543", onThisNetwork = false, homeOnly = true),
        ).forEach { case ->
            val server = case.servers.single()
            assertEquals(case.address, server.address, case.label)
            assertEquals(case.onThisNetwork, server.onThisNetwork, case.label)
            assertEquals(case.homeOnly, server.homeOnly, case.label)
        }
    }

    @Test
    fun `each server out of reach says why and leaves the others working`() = runTest {
        approvedByCabin()
        listOf(
            Triple(CABIN.copy(online = false), ConnectionAttempt(), ConnectionFailure.SERVER_OFF),
            Triple(CABIN, ConnectionAttempt(signalingAvailable = true, reflectorAnswered = false), ConnectionFailure.NETWORK_BLOCKED),
            Triple(CABIN, ConnectionAttempt(refusedByServer = true), ConnectionFailure.NOT_APPROVED),
        ).forEach { (listed, attempt, expected) ->
            platform.service.lists["cabin-list"] = listOf(listed)
            platform.servers.outOfReach[CABIN.certFingerprint] = attempt
            val model = app()
            model.saved.homeServers.value = listOf(STUDIO)
            model.refresh()
            runCurrent()

            val rows = model.servers.rows.value.associateBy { it.name }
            assertEquals(connectionFailureMessage(expected, "Cabin"), rows.getValue("Cabin").problem)
            assertEquals(ServerStanding.CONNECTED, rows.getValue(STUDIO.name).standing, "beside $expected")
        }
    }

    @Test
    fun `a server that took this device off its list stays in sight and can be cleared away`() = runTest {
        approvedByCabin()
        val model = app()
        platform.service.lists.clear()
        model.refresh()
        runCurrent()

        assertEquals(ServerStanding.REMOVED, model.servers.rows.value.single().standing)
        assertTrue(model.servers.usable.value.isEmpty())

        model.removeServer(CABIN.certFingerprint)
        runCurrent()
        assertTrue(model.servers.none.value)
    }

    /** Joining the demo replaces this device's identity, which every private server approved. */
    @Test
    fun `the demo is only offered while it cannot cost the viewer a server`() = runTest {
        approvedByCabin()
        platform.service.demoUp = true
        platform.service.lists["demo-list"] = listOf(DEMO)
        val model = app()
        model.adder.checkDemo()
        runCurrent()
        assertFalse(model.adder.demoAvailable.value)

        model.removeServer(CABIN.certFingerprint)
        runCurrent()
        assertTrue(model.adder.demoAvailable.value)
        assertEquals(listOf("cabin-list"), platform.service.left)
    }
}
