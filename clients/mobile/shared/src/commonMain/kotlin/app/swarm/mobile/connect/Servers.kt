/**
 * My Servers: every server that approved this device, what stands in the way
 * of one that can't be reached, and removing one. Servers never depend on
 * each other, so neither does anything here. Adding one is [ServerAdder]'s job.
 */
package app.swarm.mobile.connect

import app.swarm.mobile.NoticeKind
import app.swarm.mobile.Notices
import app.swarm.mobile.data.Membership
import app.swarm.mobile.data.RevokedServer
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.platform.ServiceLink
import app.swarm.tv.app.data.DEMO_SERVER_NAME
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.RosterFetch
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.app.data.mergeRosters
import app.swarm.tv.app.data.swarmsToLeave
import app.swarm.tv.app.ui.screens.myServerRows
import app.swarm.tv.app.ui.screens.nearbyServers
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.ConnectionEvidence
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.classifyConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmSummary
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn

enum class ServerStanding(val label: String) {
    CONNECTED("Connected"),
    CHECKING("Connecting…"),
    UNREACHABLE("Can't connect"),
    REMOVED("Not approved"),
}

/** One line of My Servers. */
data class ServerRow(
    val fingerprint: String,
    val name: String,
    val standing: ServerStanding,
    val onThisNetwork: Boolean,
    /** What went wrong, in one sentence, when it can't be used. */
    val problem: String?,
    /** Usable on the home network only until it is also added with a SWARM code. */
    val homeOnly: Boolean,
)

class Servers(
    private val platform: Platform,
    private val saved: SavedState,
    private val notices: Notices,
    scope: CoroutineScope,
) {
    private val transport = platform.servers

    /** Null until the service was asked. */
    private var serviceReachable: Boolean? = null

    private val reached = MutableStateFlow<Set<String>>(emptySet())
    private val failures = MutableStateFlow<Map<String, ConnectionFailure>>(emptyMap())

    /** Every server to load and play from, at the address to use now. */
    val usable: StateFlow<List<SwarmDevice>> = combine(
        saved.roster.flow,
        saved.homeServers.flow,
        platform.discovery.servers,
        ::usableServers,
    ).stateIn(scope, SharingStarted.Eagerly, usableNow())

    val rows: StateFlow<List<ServerRow>> =
        combine(usable, saved.revokedServers.flow, reached, failures) { servers, revoked, reached, failures ->
            servers.map { row(it, reached, failures) } + revoked.map(::revokedRow)
        }.stateIn(scope, SharingStarted.Eagerly, usableNow().map { row(it, emptySet(), emptyMap()) })

    /** Servers on this network that haven't approved this device. */
    val nearby: StateFlow<List<LanServer>> = combine(usable, platform.discovery.servers) { mine, found ->
        nearbyServers(found, myServerRows(mine, found, emptyList(), emptySet(), emptySet()))
    }.stateIn(scope, SharingStarted.Eagerly, emptyList())

    /** Nothing has been added yet, so the first screen is the one for adding a server. */
    val none: StateFlow<Boolean> = rows.map { it.isEmpty() }
        .stateIn(scope, SharingStarted.Eagerly, usableNow().isEmpty() && saved.revokedServers.value.isEmpty())

    /** The sentences for servers that can't be used, one each. */
    val problems: StateFlow<List<String>> = rows.map { rows -> rows.mapNotNull(ServerRow::problem).distinct() }
        .stateIn(scope, SharingStarted.Eagerly, emptyList())

    /** [usable] follows its sources a moment later; this doesn't. */
    fun usableNow(): List<SwarmDevice> =
        usableServers(saved.roster.value, saved.homeServers.value, platform.discovery.servers.value)

    /** Servers that answered just now, and that the SWARM service doesn't know this device uses. */
    fun connectedAtHomeOnly(): List<SwarmDevice> =
        usableNow().filter { it.homeOnly && it.fingerprint in reached.value }

    /**
     * Reopens the link to the SWARM service and asks it for the device list
     * of every server at once. Its being down leaves the servers last known.
     */
    suspend fun connectToService() {
        val membership = saved.membership.value ?: return
        if (platform.service == null) return
        val token = platform.tokens.load() ?: return
        if (membership.swarms.isEmpty()) return
        coroutineScope {
            val link = async { transport.linkToService(token, membership.deviceId) }
            val lists = membership.swarms.map { swarm -> async { swarm to fetch(token, swarm.id) } }.awaitAll()
            serviceReachable = lists.any { (_, fetch) -> fetch !is RosterFetch.Failed }
            useRosters(membership, lists.toMap())
            // The lists can load while signaling is down; servers away from home need both.
            if (link.await() == ServiceLink.UNREACHABLE) serviceReachable = false
        }
    }

    private suspend fun fetch(token: String, swarmId: String): RosterFetch = try {
        RosterFetch.Loaded(checkNotNull(platform.service).serversOf(token, swarmId))
    } catch (error: StunClientError) {
        platform.log("could not read a server's device list", error)
        if (error.removedThisDevice) RosterFetch.Removed else RosterFetch.Failed(null)
    }

    private fun useRosters(asked: Membership, fetched: Map<SwarmSummary, RosterFetch>) {
        // A server may have been added or removed while the lists were loading.
        val current = saved.membership.value ?: return
        val answers = fetched.filterKeys { swarm -> current.swarms.any { it.id == swarm.id } }
        if (answers.isEmpty() || current.deviceId != asked.deviceId) return
        val before = saved.roster.value
        val demo = demoSwarms(current)
        val after = mergeRosters(answers.mapKeys { it.key.id }, before)
            .filterNot { it.fingerprint in saved.hiddenServers.value }
            .map { if (it.swarmIds.any(demo::contains)) it.copy(device = it.device.copy(name = DEMO_SERVER_NAME)) else it }
        val removedFrom = answers.filterValues { it == RosterFetch.Removed }.keys.mapTo(hashSetOf()) { it.id }
        val listed = after.mapTo(hashSetOf()) { it.fingerprint }
        val lost = before.filter { server -> server.fingerprint !in listed && server.swarmIds.any { it in removedFrom } }
        saved.roster.value = after
        saved.revokedServers.value = saved.revokedServers.value.filterNot { it.fingerprint in listed }
        saved.membership.value = current.copy(swarms = current.swarms.filterNot { it.id in removedFrom })
        // One also approved on the home network still works there, so it isn't gone.
        val home = saved.homeServers.value.mapTo(hashSetOf()) { it.fingerprint }
        lost.filterNot { it.fingerprint in home }.forEach(::markRevoked)
    }

    private fun demoSwarms(membership: Membership): List<String> =
        membership.swarms.filter { it.name == DEMO_SERVER_NAME }.map { it.id }

    /** The public demo, which lets everyone browse and play and takes nothing back from them. */
    fun isDemo(server: SwarmDevice): Boolean {
        val demo = demoSwarms(saved.membership.value ?: return false)
        return saved.roster.value.any { it.fingerprint == server.fingerprint && it.swarmIds.any(demo::contains) }
    }

    private fun markRevoked(server: RosterServer) {
        if (saved.revokedServers.value.none { it.fingerprint == server.fingerprint }) {
            saved.revokedServers.value += RevokedServer(server.fingerprint, server.device.name)
        }
    }

    /** Records who answered the last time the library was loaded. */
    fun noteLoaded(asked: List<SwarmDevice>, unreachable: List<SwarmDevice>) {
        val failed = unreachable.mapTo(hashSetOf()) { it.fingerprint }
        failures.value = unreachable.associate { it.fingerprint to explain(it) }
        reached.value = asked.mapTo(hashSetOf()) { it.fingerprint } - failed
    }

    fun noteReached(server: SwarmDevice) {
        failures.value -= server.fingerprint
        reached.value += server.fingerprint
    }

    fun noteLost(server: SwarmDevice) {
        failures.value += server.fingerprint to explain(server)
        reached.value -= server.fingerprint
    }

    /** Every server is about to be tried again. */
    fun noteChecking() {
        failures.value = emptyMap()
        reached.value = emptySet()
    }

    fun isReachable(serverId: String): Boolean =
        usable.value.none { it.deviceId == serverId && it.fingerprint in failures.value }

    fun failureOf(server: SwarmDevice): ConnectionFailure? = failures.value[server.fingerprint]

    /** Why [server] couldn't be reached just now. */
    fun explain(server: SwarmDevice): ConnectionFailure {
        val listed = saved.roster.value.firstOrNull { it.fingerprint == server.fingerprint }
        return classifyConnectionFailure(
            ConnectionEvidence(
                online = platform.network.state.value.online,
                serviceReachable = serviceReachable.takeIf { listed != null },
                serverOnline = listed?.device?.online?.takeIf { serviceReachable == true },
                attempt = transport.lastAttempt(server.deviceId) ?: ConnectionAttempt(),
            ),
        )
    }

    /** Takes one server off this device, on the service and at home. Every other server keeps working. */
    suspend fun remove(fingerprint: String): Boolean {
        val name = rows.value.firstOrNull { it.fingerprint == fingerprint }?.name ?: "the server"
        val roster = saved.roster.value
        val leaving = swarmsToLeave(fingerprint, roster)
        for (swarmId in leaving) {
            if (!leave(swarmId)) {
                notices.show(
                    "Couldn't remove $name because the SWARM service can't be reached. Try again later.",
                    NoticeKind.ERROR,
                )
                return false
            }
        }
        // An old list that names other servers too is kept, so this server is hidden instead.
        val stillListed = roster.any { it.fingerprint == fingerprint && (it.swarmIds - leaving).isNotEmpty() }
        val ids = (usableNow() + saved.homeServers.value.map(LanServer::asSwarmDevice))
            .filter { it.fingerprint == fingerprint }
            .mapTo(linkedSetOf()) { it.deviceId }
        if (stillListed) saved.hiddenServers.value += fingerprint
        saved.membership.value = saved.membership.value?.let { it.copy(swarms = it.swarms.filterNot { s -> s.id in leaving }) }
        saved.roster.value = saved.roster.value.filterNot { it.fingerprint == fingerprint }
        saved.homeServers.value = saved.homeServers.value.filterNot { it.fingerprint == fingerprint }
        saved.revokedServers.value = saved.revokedServers.value.filterNot { it.fingerprint == fingerprint }
        failures.value -= fingerprint
        reached.value -= fingerprint
        ids.forEach { transport.forget(it) }
        notices.show("Removed $name from this device.", NoticeKind.SUCCESS)
        return true
    }

    private suspend fun leave(swarmId: String): Boolean {
        val service = platform.service ?: return true
        val membership = saved.membership.value ?: return true
        val token = platform.tokens.load() ?: return true
        return try {
            service.leave(token, swarmId, membership.deviceId)
            true
        } catch (error: StunClientError) {
            // Already off that server's list, which is what was asked for.
            if (!error.removedThisDevice) platform.log("could not leave a server's device list", error)
            error.removedThisDevice
        }
    }

    private fun row(server: SwarmDevice, reached: Set<String>, failures: Map<String, ConnectionFailure>): ServerRow {
        val failure = failures[server.fingerprint]
        return ServerRow(
            fingerprint = server.fingerprint,
            name = server.name,
            standing = when {
                failure == ConnectionFailure.NOT_APPROVED -> ServerStanding.REMOVED
                failure != null -> ServerStanding.UNREACHABLE
                server.fingerprint in reached -> ServerStanding.CONNECTED
                else -> ServerStanding.CHECKING
            },
            onThisNetwork = server.onThisNetwork,
            problem = failure?.let { transport.failureMessage(server, it) },
            homeOnly = server.homeOnly,
        )
    }

    private fun revokedRow(server: RevokedServer) = ServerRow(
        fingerprint = server.fingerprint,
        name = server.name,
        standing = ServerStanding.REMOVED,
        onThisNetwork = false,
        problem = connectionFailureMessage(ConnectionFailure.NOT_APPROVED, server.name),
        homeOnly = false,
    )
}

/** The service answered, and this device isn't on that server's list any more. */
internal val StunClientError.removedThisDevice: Boolean
    get() = this is StunClientError.Api &&
        ((status == 401 && code == "unauthorized") || (status == 403 && code == "forbidden"))
