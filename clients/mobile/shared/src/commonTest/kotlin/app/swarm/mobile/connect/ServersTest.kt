package app.swarm.mobile.connect

import app.swarm.mobile.AppModel
import app.swarm.mobile.data.Membership
import app.swarm.mobile.fakes.CABIN
import app.swarm.mobile.fakes.DEMO
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import app.swarm.tv.core.rest.ActivationStatus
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

    /** Issue #907. Fire TV runs the same rules. */
    @Test
    fun `a server approved at home is set up for away by itself and nothing else changes`() = runTest {
        val studio = CABIN.copy(deviceId = "studio", name = STUDIO.name, certFingerprint = STUDIO.certFingerprint)
        approvedByCabin()
        val list = SwarmSummary("studio-list", STUDIO.name)
        val asked = mutableListOf<String>()
        var ready: Int? = 503
        platform.service.approvedInto = list
        platform.service.lists[list.id] = listOf(studio.copy(certFingerprint = "e".repeat(64)))
        platform.nearby.value = listOf(STUDIO)
        platform.servers.libraries[CABIN.certFingerprint] = listOf(movie("Heist"))
        platform.servers.answers = { server, path ->
            assertEquals(STUDIO.certFingerprint, server.fingerprint)
            asked += path
            if (path.endsWith("/87654321")) platform.service.status = ActivationStatus.APPROVED
            ready
        }
        val model = app()
        model.saved.homeServers.value = listOf(STUDIO)
        model.enterForeground()
        fun homeOnly() = model.servers.rows.value.single { it.name == STUDIO.name }.homeOnly
        fun pass(minutes: Int) {
            testScheduler.advanceTimeBy(minutes * 60_000L)
            runCurrent()
        }

        // The server isn't ready, or too old to know the question: no code is spent, and it is asked less and less.
        for (answer in listOf(503, 404)) {
            ready = answer
            pass(60)
        }
        assertEquals(List(asked.size) { "/activation/remote" }, asked)
        assertTrue(asked.size in 4..5, "asked ${asked.size} times in two hours")
        assertEquals(emptyList(), platform.service.codesFor)

        // Ready, but while something plays it waits.
        ready = 204
        model.play(model.library.view.value.entries.single())
        pass(12 * 60)
        assertEquals(emptyList(), platform.service.codesFor)
        model.video.close()

        // The service names another certificate for this server: refused, and taken back.
        pass(1)
        assertEquals(listOf<String?>("token"), platform.service.codesFor)
        assertEquals(listOf(list.id), platform.service.left)
        assertTrue(homeOnly())

        platform.service.lists[list.id] = listOf(studio)
        pass(7 * 60)
        assertFalse(homeOnly())
        assertEquals(listOf("cabin-list", list.id), model.saved.membership.value?.swarms?.map { it.id })
        assertEquals("token", platform.tokens.load())
        assertEquals(setOf("Cabin", STUDIO.name), model.servers.rows.value.mapTo(hashSetOf()) { it.name })
        platform.nearby.value = emptyList()
        runCurrent()
        assertEquals("203.0.113.7:8543", model.servers.usable.value.single { it.deviceId == "studio" }.address)
    }
}
