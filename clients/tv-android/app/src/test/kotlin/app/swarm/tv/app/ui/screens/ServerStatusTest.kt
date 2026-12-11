package app.swarm.tv.app.ui.screens

import app.swarm.tv.app.data.LanServer
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class ServerStatusTest {
    private val saved = LanServer(
        serviceName = "SWARM Media Server abc",
        name = "Living Room",
        host = "192.168.0.10",
        peerPort = 8543,
        pairingPort = 8544,
        certFingerprint = "ab".repeat(32),
    )

    @Test
    fun `my servers lists every server, reachable or not`() {
        val home = device("home", online = true)
        val away = device("away", online = false)
        val phone = device("phone", online = true, type = DeviceType.CLIENT)

        assertEquals(
            listOf("home" to ServerStatus.CONNECTED, "away" to ServerStatus.OFFLINE),
            rows(devices = listOf(home, away, phone)).map { it.name to it.status },
        )
    }

    @Test
    fun `a server approved both ways is listed once`() {
        val throughSwarm = device("home", online = true, fingerprint = saved.certFingerprint.uppercase())

        val row = rows(devices = listOf(throughSwarm), discovered = listOf(saved), paired = listOf(saved)).single()

        assertEquals("home", row.name)
        assertEquals(saved, row.lan)
        assertEquals("Connected on your network", serverSubtitle(row))
    }

    @Test
    fun `paired server remains visible as offline when discovery is lost`() {
        val row = rows(paired = listOf(saved)).single()

        assertEquals(ServerStatus.OFFLINE, row.status)
        assertEquals(saved, row.lan)
        assertEquals(false, row.onLan)
    }

    @Test
    fun `discovery supplies a paired server's current route`() {
        val discovered = saved.copy(host = "192.168.0.22", peerPort = 9553)

        val row = rows(discovered = listOf(discovered), paired = listOf(saved)).single()

        assertEquals(discovered, row.lan)
        assertEquals(true, row.onLan)
    }

    @Test
    fun `a server that is only found on the network is available, not connected`() {
        // The reported state: paired, visible over mDNS, no session — it used to
        // read "connected" next to a greyed-out Browse button.
        val row = rows(discovered = listOf(saved), paired = listOf(saved)).single()

        assertEquals(ServerStatus.AVAILABLE, row.status)
        assertEquals("Found on your network. Select to connect.", serverSubtitle(row))
    }

    @Test
    fun `a server this TV failed to reach is not called connected`() {
        val home = device("home", online = true)

        val row = rows(devices = listOf(home), unreachable = setOf(home.certFingerprint)).single()

        assertEquals(ServerStatus.UNREACHABLE, row.status)
    }

    @Test
    fun `disconnecting one server leaves the others as they were`() {
        val home = device("home", online = true)
        val other = device("other", online = true)

        assertEquals(
            listOf(ServerStatus.DISCONNECTED, ServerStatus.CONNECTED),
            rows(devices = listOf(home, other), disconnected = setOf(home.certFingerprint)).map { it.status },
        )
    }

    @Test
    fun `only servers that have not approved this TV are offered nearby`() {
        val stranger = saved.copy(name = "Garage", certFingerprint = "cd".repeat(32))
        val mine = rows(discovered = listOf(saved, stranger), paired = listOf(saved))

        assertEquals(listOf(stranger), nearbyServers(listOf(saved, stranger, stranger), mine))
    }

    @Test
    fun `an unreachable SWARM service is reported as that, not as having no servers`() {
        assertEquals(
            "Can't reach the SWARM service right now. Servers found on this network are listed below.",
            myServersMessage(hasServers = false, serviceUnreachable = true),
        )
        assertEquals("No servers yet. Select Add Server to connect one.", myServersMessage(false, false))
        assertEquals(null, myServersMessage(hasServers = true, serviceUnreachable = false))
    }

    @Test
    fun `the library names the servers missing from it`() {
        assertEquals(null, unreachableServersMessage(emptyList()))
        assertEquals("Can't reach Den right now.", unreachableServersMessage(listOf("Den")))
        assertEquals("Can't reach Den or Garage right now.", unreachableServersMessage(listOf("Den", "Garage")))
    }

    @Test
    fun `browse opens the catalog when a server is connected`() {
        assertEquals(BrowseAction.OpenCatalog, browseAction(true, rows(discovered = listOf(saved), paired = listOf(saved))))
    }

    @Test
    fun `browse connects first when a paired server is found but there is no session`() {
        assertEquals(
            BrowseAction.ConnectFirst(saved),
            browseAction(false, rows(discovered = listOf(saved), paired = listOf(saved))),
        )
    }

    @Test
    fun `browse stays unavailable when there is nothing to connect to`() {
        // Paired, but not currently found.
        assertEquals(BrowseAction.Unavailable, browseAction(false, rows(paired = listOf(saved))))
        // Found, but this TV has never paired with it.
        assertEquals(BrowseAction.Unavailable, browseAction(false, rows(discovered = listOf(saved))))
        // Found and paired, but the person disconnected it on purpose.
        assertEquals(
            BrowseAction.Unavailable,
            browseAction(false, rows(discovered = listOf(saved), paired = listOf(saved), disconnected = setOf(saved.certFingerprint))),
        )
    }

    @Test
    fun `browse skips a server it cannot use and picks one it can`() {
        val other = saved.copy(name = "Garage", certFingerprint = "cd".repeat(32), host = "192.168.0.11")

        assertEquals(
            BrowseAction.ConnectFirst(other),
            browseAction(false, rows(discovered = listOf(other), paired = listOf(saved, other))),
        )
    }

    private fun rows(
        devices: List<SwarmDevice> = emptyList(),
        discovered: List<LanServer> = emptyList(),
        paired: List<LanServer> = emptyList(),
        disconnected: Set<String> = emptySet(),
        unreachable: Set<String> = emptySet(),
    ) = myServerRows(devices, discovered, paired, disconnected, unreachable)

    private fun device(
        name: String,
        online: Boolean,
        type: DeviceType = DeviceType.SERVER,
        fingerprint: String = name.padEnd(64, '0'),
    ) = SwarmDevice(deviceId = name, name = name, deviceType = type, certFingerprint = fingerprint, online = online)
}
