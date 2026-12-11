package app.swarm.tv.app.data

import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class ServerRosterTest {
    private fun server(name: String, online: Boolean = true, fingerprint: String = "$name-cert") =
        SwarmDevice(name, name, DeviceType.SERVER, fingerprint, online = online)

    private val thisTv = SwarmDevice("tv", "Fire TV", DeviceType.CLIENT, "tv-cert", online = true)

    private fun loaded(vararg devices: SwarmDevice) = RosterFetch.Loaded(devices.toList() + thisTv)

    @Test
    fun `a TV approved by two servers sees both`() {
        val merged = mergeRosters(mapOf("a-list" to loaded(server("a")), "b-list" to loaded(server("b"))), emptyList())

        assertEquals(listOf("a", "b"), merged.map { it.device.name })
    }

    @Test
    fun `a server named by two lists appears once`() {
        val merged = mergeRosters(
            mapOf(
                "one" to loaded(server("a", online = false, fingerprint = "AB12")),
                "two" to loaded(server("a", online = true, fingerprint = " ab12 ")),
            ),
            emptyList(),
        )

        assertEquals(setOf("one", "two"), merged.single().swarmIds)
        assertTrue(merged.single().device.online)
    }

    @Test
    fun `one list failing keeps the others, and its own servers as offline`() {
        val known = mergeRosters(mapOf("a-list" to loaded(server("a")), "b-list" to loaded(server("b"))), emptyList())

        val merged = mergeRosters(
            mapOf("a-list" to RosterFetch.Failed("timeout"), "b-list" to loaded(server("b"))),
            known,
        )

        assertEquals(listOf("a" to false, "b" to true), merged.map { it.device.name to it.device.online })
    }

    @Test
    fun `a server that removed this TV is gone, and no other is`() {
        val known = mergeRosters(mapOf("a-list" to loaded(server("a")), "b-list" to loaded(server("b"))), emptyList())

        val merged = mergeRosters(
            mapOf("a-list" to RosterFetch.Removed, "b-list" to RosterFetch.Failed("timeout")),
            known,
        )

        assertEquals(listOf("b"), merged.map { it.device.name })
    }

    @Test
    fun `removing a server leaves only its own list`() {
        val servers = mergeRosters(mapOf("a-list" to loaded(server("a")), "b-list" to loaded(server("b"))), emptyList())

        assertEquals(setOf("a-list"), swarmsToLeave("a-cert", servers))
    }

    @Test
    fun `a list other servers are on too is kept`() {
        val servers = mergeRosters(mapOf("shared" to loaded(server("a"), server("b"))), emptyList())

        assertEquals(emptySet<String>(), swarmsToLeave("a-cert", servers))
    }

    @Test
    fun `disconnects saved per swarm carry over to each server`() {
        assertEquals(
            setOf("a", "b"),
            disconnectedServersFromSwarms(mapOf("swarm-1" to setOf("a"), "swarm-2" to setOf("a", "b"))),
        )
    }

    @Test
    fun `disconnects that never outlived the app do not start to`() {
        assertEquals(
            emptySet<String>(),
            disconnectedServersFromSwarms(mapOf("lan" to setOf("a"), "connection-setup" to setOf("b"))),
        )
    }
}
