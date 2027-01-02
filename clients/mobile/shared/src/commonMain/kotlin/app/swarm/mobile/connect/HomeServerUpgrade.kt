/** How this app lets [AwayAccess] make servers approved at home work from anywhere. */
package app.swarm.mobile.connect

import app.swarm.mobile.data.SavedState
import app.swarm.mobile.library.Library
import app.swarm.mobile.platform.Platform
import app.swarm.tv.app.data.AwayAccess
import app.swarm.tv.app.data.AwayAccessHost
import app.swarm.tv.app.data.ServerApproval
import app.swarm.tv.app.data.ServerListService
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.SwarmDevice

class HomeServerUpgrade(
    private val platform: Platform,
    private val saved: SavedState,
    private val servers: Servers,
    private val adder: ServerAdder,
    private val library: Library,
    /** The app is in front, so its connections are alive. */
    private val inFront: () -> Boolean,
    private val quiet: () -> Boolean,
    /** A server is now reached another way: link to the service and load again. */
    private val onUpgraded: () -> Unit,
) : AwayAccessHost {
    suspend fun run() = AwayAccess(this).keepUpgrading()

    override val service: ServerListService? get() = platform.service
    override fun registration(): DeviceRegistration = adder.registration()
    override suspend fun accessToken(): String? = adder.accessToken()
    override fun joinedLists(): Set<String> = saved.membership.value?.swarms.orEmpty().mapTo(hashSetOf()) { it.id }
    override fun homeOnlyServers(): List<SwarmDevice> = if (inFront()) servers.connectedAtHomeOnly() else emptyList()
    override fun isHomeServer(fingerprint: String): Boolean =
        saved.homeServers.value.any { it.fingerprint == fingerprint }

    override fun isQuiet(): Boolean = quiet()
    override suspend fun ask(server: SwarmDevice, path: String): Int? = platform.servers.ask(server, path)

    override suspend fun preload(server: SwarmDevice) {
        platform.servers.loadLibrary(listOf(here(server))) {}
    }

    override suspend fun adopt(approval: ServerApproval.ThroughService, server: SwarmDevice) {
        val (before, others) = servers.usableNow().partition { it.fingerprint == server.fingerprint }
        // Titles name the server they came from, so the library changes together with the list.
        val entries = platform.servers.storedLibrary(others + here(server))
        library.stopFollowing()
        adder.saveAwayApproval(approval, server)
        if (entries.isNotEmpty()) library.use(entries)
        before.filter { it.deviceId != server.deviceId }.forEach { platform.servers.forget(it.deviceId) }
        onUpgraded()
    }

    private fun here(server: SwarmDevice) = routeTo(server, platform.discovery.servers.value)
}
