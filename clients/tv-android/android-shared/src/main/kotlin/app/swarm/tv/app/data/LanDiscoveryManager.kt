package app.swarm.tv.app.data

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.io.Closeable
import java.net.Inet4Address
import java.util.ArrayDeque
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Discovers `_swarm-peer._udp` services using Android's native DNS-SD API.
 * A multicast lock is held only while discovery is active; some Fire TV and
 * Android TV Wi-Fi drivers otherwise filter mDNS packets before NSD sees them.
 */
class LanDiscoveryManager(
    context: Context,
    private val pairing: LanPairingClient = LanPairingClient(),
) : Closeable, LanPairing by pairing {
    companion object {
        private const val SERVICE_TYPE = "_swarm-peer._udp."
    }

    private val nsd = context.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val resolved = linkedMapOf<String, LanServer>()
    private val resolveQueue = ArrayDeque<NsdServiceInfo>()
    private var resolving = false
    private var multicastLock: WifiManager.MulticastLock? = null

    private val _servers = MutableStateFlow<List<LanServer>>(emptyList())
    val servers: StateFlow<List<LanServer>> = _servers.asStateFlow()

    /** The running search. Android refuses to start a listener again before it
     * has finished stopping, so every start gets its own and an old one is ignored. */
    private var discovery: NsdManager.DiscoveryListener? = null

    private inner class Discovery : NsdManager.DiscoveryListener {
        private val isCurrent get() = discovery === this

        override fun onDiscoveryStarted(serviceType: String) = Unit

        override fun onServiceFound(serviceInfo: NsdServiceInfo) {
            if (isCurrent && serviceInfo.serviceType.startsWith(SERVICE_TYPE)) {
                resolveQueue.addLast(serviceInfo)
                resolveNext()
            }
        }

        override fun onServiceLost(serviceInfo: NsdServiceInfo) {
            if (!isCurrent) return
            resolved.remove(serviceInfo.serviceName)
            publish()
        }

        override fun onDiscoveryStopped(serviceType: String) = Unit
        override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) = stopIfCurrent()
        override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = stopIfCurrent()

        private fun stopIfCurrent() {
            if (isCurrent) stopAfterFailure()
        }
    }

    fun start() {
        mainHandler.post {
            if (discovery != null) return@post
            val listener = Discovery().also { discovery = it }
            multicastLock = wifi?.createMulticastLock("swarm-lan-discovery")?.apply {
                setReferenceCounted(false)
                acquire()
            }
            runCatching { nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener) }
                .onFailure { stopAfterFailure() }
        }
    }

    @Suppress("DEPRECATION")
    private fun resolveNext() {
        if (resolving || resolveQueue.isEmpty()) return
        resolving = true
        val service = resolveQueue.removeFirst()
        nsd.resolveService(service, object : NsdManager.ResolveListener {
            override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) = finishResolve()

            override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                parse(serviceInfo)?.let { resolved[serviceInfo.serviceName] = it }
                publish()
                finishResolve()
            }
        })
    }

    private fun finishResolve() {
        resolving = false
        resolveNext()
    }

    private fun parse(info: NsdServiceInfo): LanServer? {
        fun attribute(name: String): String? = info.attributes[name]?.toString(Charsets.UTF_8)
        val fingerprint = attribute("fingerprint")?.lowercase()?.takeIf(::isCertFingerprint) ?: return null
        val host = hostAddress(info) ?: return null
        val peerPort = attribute("peer_port")?.toIntOrNull() ?: info.port
        val pairingPort = attribute("pair_port")?.toIntOrNull() ?: return null
        if (peerPort !in 1..65535 || pairingPort !in 1..65535) return null
        return LanServer(
            serviceName = info.serviceName,
            name = attribute("name")?.takeIf(String::isNotBlank) ?: info.serviceName,
            host = host,
            peerPort = peerPort,
            pairingPort = pairingPort,
            certFingerprint = fingerprint,
        )
    }

    // NsdServiceInfo.getHostAddresses() only exists on API 34+; Fire TV
    // devices (API 25-30) must keep using the deprecated getHost().
    private fun hostAddress(info: NsdServiceInfo): String? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            info.hostAddresses.firstOrNull { it is Inet4Address }?.hostAddress
                ?: info.hostAddresses.firstOrNull()?.hostAddress
        } else {
            @Suppress("DEPRECATION")
            info.host?.hostAddress
        }

    private fun publish() {
        _servers.value = resolved.values.sortedBy { it.name.lowercase() }
    }

    private fun stopAfterFailure() {
        discovery = null
        resolving = false
        resolveQueue.clear()
        multicastLock?.takeIf { it.isHeld }?.release()
        multicastLock = null
    }

    override fun close() {
        mainHandler.post {
            discovery?.let { runCatching { nsd.stopServiceDiscovery(it) } }
            stopAfterFailure()
            resolved.clear()
            publish()
        }
    }

    suspend fun beginTestingPairing(
        server: LanServer,
        deviceName: String,
        fingerprint: String,
        testingToken: String?,
    ): Result<LanPairingActivation> = pairing.beginTestingPairing(server, deviceName, fingerprint, testingToken)

    suspend fun endTestingPairing(server: LanServer, activation: LanPairingActivation): Result<Unit> =
        pairing.endTestingPairing(server, activation)
}
