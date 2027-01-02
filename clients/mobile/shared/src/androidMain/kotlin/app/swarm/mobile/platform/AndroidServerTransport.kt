/** Servers over QUIC, using the same connection code as the Fire TV app. */
package app.swarm.mobile.platform

import android.content.Context
import app.swarm.tv.app.data.AndroidCatalogCache
import app.swarm.tv.app.data.ClientIdentity
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.PunchFallback
import app.swarm.tv.core.client.SignalingClient
import app.swarm.tv.core.client.SignalingError
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.mappingVariesByPort
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.ClientResolutionNotification
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.signal.SignalMessage
import app.swarm.tv.core.transport.observedPublicPorts
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.URI
import java.security.SecureRandom
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.DelicateCoroutinesApi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** The same limits as on Fire TV: for every server together, and for one of several. */
private const val LOAD_TIMEOUT_MS = 45_000L
private const val ONE_OF_SEVERAL_TIMEOUT_MS = 40_000L

class AndroidServerTransport(
    context: Context,
    private val serviceUrl: String?,
    private val network: NetworkMonitor,
    private val identity: ClientIdentity,
    private val capabilities: CapabilityProfile,
    private val scope: CoroutineScope,
) : ServerTransport {
    /** Other apps can reach this address too, so its paths start with something they can't guess. */
    private val session = CatalogSession(PeerLoopbackProxy.start(newSecret()), AndroidCatalogCache(context))
    private val certificate = identity.certificate
    private val key = identity.privateKey

    private class Link(
        val accessToken: String,
        val deviceId: String,
        val signaling: SignalingClient,
        private val inbound: ReceiveChannel<SignalMessage>,
        /** [networks] when this was opened. */
        val network: Int,
    ) {
        @OptIn(DelicateCoroutinesApi::class)
        val closed: Boolean get() = inbound.isClosedForReceive
    }

    private val linking = Mutex()

    /** Counts network changes. A link opened before the latest one no longer works. */
    private val networks = MutableStateFlow(0)

    /** Guards [networks] against a link being installed while the network changes. */
    private val installing = Any()

    @Volatile
    private var link: Link? = null
    private val mayFail = MutableStateFlow(false)
    override val remoteMayFail: StateFlow<Boolean> = mayFail.asStateFlow()

    init {
        // Every way of reaching a server, the players' own reconnects included, goes past this.
        session.beforePunch = ::relinkIfUnusable
    }

    override suspend fun linkToService(accessToken: String, deviceId: String): ServiceLink =
        linking.withLock { open(accessToken, deviceId) }

    private suspend fun open(accessToken: String, deviceId: String): ServiceLink = withContext(Dispatchers.IO) {
        val url = serviceUrl ?: return@withContext ServiceLink.UNREACHABLE
        var result: ServiceLink?
        // Null means the network changed meanwhile, so what was opened is on the old one.
        do {
            result = openOn(networks.value, url, accessToken, deviceId)
        } while (result == null)
        result
    }

    private suspend fun openOn(network: Int, url: String, accessToken: String, deviceId: String): ServiceLink? {
        var connected: kotlin.Result<Pair<SignalingClient, ReceiveChannel<SignalMessage>>>? = null
        coroutineScope {
            val connecting = launch {
                connected = runCatching { SignalingClient.connect(url, accessToken, deviceId, capabilities) }
            }
            // No use waiting out a handshake on a network that is gone.
            val changed = launch {
                networks.first { it != network }
                connecting.cancel()
            }
            connecting.join()
            changed.cancel()
        }
        if (networks.value != network) {
            connected?.getOrNull()?.first?.abort()
            return null
        }
        val (signaling, inbound) = connected?.getOrNull() ?: return when (connected?.exceptionOrNull()) {
            is SignalingError.Rejected -> ServiceLink.REFUSED
            else -> ServiceLink.UNREACHABLE
        }
        // The reflector runs next to the service, on the ports it just named.
        val host = runCatching { URI(url).host?.let(InetAddress::getByName) }.getOrNull()
        val port = signaling.reflectorPorts.firstOrNull()
        if (host == null || port == null) {
            signaling.close()
            return ServiceLink.UNREACHABLE
        }
        synchronized(installing) {
            if (networks.value != network) {
                signaling.abort()
                return null
            }
            link?.signaling?.close()
            link = Link(accessToken, deviceId, signaling, inbound, network)
            session.punchFallback = PunchFallback(signaling, inbound, InetSocketAddress(host, port), identity.fingerprint)
        }
        checkMapping(host, signaling.reflectorPorts)
        return ServiceLink.CONNECTED
    }

    private fun checkMapping(host: InetAddress, ports: List<Int>) {
        mayFail.value = false
        if (!network.state.value.mobileData) return
        scope.launch(Dispatchers.IO) {
            mayFail.value = runCatching { mappingVariesByPort(observedPublicPorts(host, ports)) }.getOrDefault(false)
        }
    }

    override fun unlinkFromService() {
        session.punchFallback = null
        link?.signaling?.close()
        link = null
    }

    private fun usable(link: Link) = !link.closed && link.network == networks.value

    /**
     * The service may have hung up since, or the network the link was made on is
     * gone. Without a new one, a server away from home can't be reached again.
     */
    private suspend fun relinkIfUnusable() {
        if (link?.let(::usable) != false) return
        linking.withLock {
            link?.takeUnless(::usable)?.let { open(it.accessToken, it.deviceId) }
        }
    }

    override suspend fun storedLibrary(servers: List<SwarmDevice>): List<MergedEntry> =
        withContext(Dispatchers.IO) { session.cachedEntries(servers, certificate, key) }

    override suspend fun loadLibrary(servers: List<SwarmDevice>, onProgress: suspend (LibraryLoad) -> Unit): LibraryLoad =
        withContext(Dispatchers.IO) {
            val each = ONE_OF_SEVERAL_TIMEOUT_MS.takeIf { servers.size > 1 }
            val loaded = withTimeoutOrNull(LOAD_TIMEOUT_MS) {
                session.refresh(servers, certificate, key, each) { onProgress(LibraryLoad(it.entries, it.unreachable)) }
            }
            loaded?.let { LibraryLoad(it.entries, it.unreachable) }
                ?: LibraryLoad(session.cachedEntries(servers, certificate, key), unreachable = servers)
        }

    override suspend fun nextChange(server: SwarmDevice, all: List<SwarmDevice>): LibraryChange =
        withContext(Dispatchers.IO) {
            session.pollChanges(server, all, certificate, key).let { LibraryChange(it.entries, it.supported) }
        }

    override suspend fun canReach(server: SwarmDevice): Boolean =
        withContext(Dispatchers.IO) { session.probe(server, certificate, key) }

    override suspend fun ask(server: SwarmDevice, path: String): Int? =
        withContext(Dispatchers.IO) { session.ask(server, path, certificate, key) }

    override fun lastAttempt(serverId: String): ConnectionAttempt? = session.lastAttempt(serverId)

    override suspend fun dropConnections() = withContext(Dispatchers.IO) {
        synchronized(installing) {
            networks.value += 1
            session.punchFallback = null
            // Not closed: that waits for an answer a network that is gone never gives.
            link?.signaling?.abort()
        }
        session.dropConnections()
    }

    override suspend fun preferDirect(serverId: String) = withContext(Dispatchers.IO) { session.preferDirect(serverId) }

    override suspend fun forget(serverId: String) = withContext(Dispatchers.IO) { session.forget(serverId) }

    override suspend fun preparePlayback(
        server: SwarmDevice,
        entryKey: String,
        startSecs: Long,
        capabilities: CapabilityProfile,
    ): PlaybackSource = withContext(Dispatchers.IO) {
        val chosen = session.preparePlayback(server, entryKey, startSecs, certificate, key, capabilities)
        PlaybackSource(chosen.url, chosen.mode, chosen.maxBitrate, chosen.sessionId, chosen.lyrics, chosen.subtitles)
    }

    override suspend fun stopPlayback(server: SwarmDevice, sessionId: String) =
        withContext(Dispatchers.IO) { session.stopPlayback(server, sessionId, certificate, key) }

    override suspend fun report(server: SwarmDevice, report: ClientErrorReport): Boolean =
        withContext(Dispatchers.IO) { session.reportError(server, report, certificate, key) }

    override suspend fun resolvedProblems(server: SwarmDevice, clientId: String): List<ClientResolutionNotification> =
        withContext(Dispatchers.IO) { session.resolutionNotifications(server, clientId, certificate, key) }

    override suspend fun dismissResolvedProblem(server: SwarmDevice, clientId: String, id: Long) =
        withContext(Dispatchers.IO) { session.dismissResolutionNotification(server, clientId, id, certificate, key) }

    override suspend fun like(server: SwarmDevice, like: LikeToggle) =
        withContext(Dispatchers.IO) { session.toggleLike(server, like, certificate, key) }

    override fun localUrl(serverId: String, path: String): String = session.urlFor(serverId, path)
}

private fun newSecret(): String =
    ByteArray(32).also(SecureRandom()::nextBytes).joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') }
