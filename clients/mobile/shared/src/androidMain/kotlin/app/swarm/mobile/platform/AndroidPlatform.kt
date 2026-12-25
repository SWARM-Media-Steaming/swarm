/** Android's side of [Platform]. */
package app.swarm.mobile.platform

import android.content.Context
import android.util.Log
import app.swarm.mobile.playback.MusicEngine
import app.swarm.mobile.playback.PictureEngine
import app.swarm.tv.app.data.AndroidCapabilityProbe
import app.swarm.tv.app.data.AndroidDeviceIdentity
import app.swarm.tv.app.data.AndroidProblemReportDiagnostics
import app.swarm.tv.app.data.AndroidTokenStore
import app.swarm.tv.app.data.ClientIdentity
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.LanPairing
import app.swarm.tv.app.data.LanPairingClient
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.androidMachineId
import app.swarm.tv.app.data.resolveDeviceName
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.token.TokenStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.withContext

private const val TAG = "SWARM"

/** What the app module knows about the build. */
data class AppBuild(
    val versionName: String,
    /** Package, version and build type, for problem reports. */
    val description: String,
    /** Where the SWARM service is. Blank in a build that has none. */
    val serviceUrl: String,
)

class AndroidPlatform private constructor(
    context: Context,
    build: AppBuild,
    identity: ClientIdentity,
    capabilities: CapabilityProfile,
    override val store: KeyValueStore,
    override val tokens: TokenStore,
    scope: CoroutineScope,
) : Platform {
    /** Only over HTTPS: this carries the token that stands for this device. */
    private val serviceUrl = build.serviceUrl.trim().trimEnd('/').takeIf { it.startsWith("https://") }

    override val device = DeviceFacts(
        defaultName = resolveDeviceName(context, fallback = "Android device"),
        machineId = androidMachineId(context),
        certFingerprint = identity.fingerprint,
        platform = "android",
        appVersion = build.versionName,
        capabilities = capabilities,
    )
    override val network = AndroidNetwork(context)
    private val lan = LanDiscoveryManager(context, LanPairingClient("device"))
    override val pairing: LanPairing = lan
    override val discovery = object : ServerDiscovery {
        override val servers: StateFlow<List<LanServer>> = lan.servers
        override fun start() = lan.start()
        override fun stop() = lan.close()
    }
    override val service = serviceUrl?.let(::AndroidSwarmService)
    override val servers = AndroidServerTransport(context, serviceUrl, network, identity, capabilities, scope)
    override val video = PictureEngine(context, scope)
    override val music = MusicEngine(context, scope)
    override val diagnostics = AndroidProblemReportDiagnostics(context, build.description)

    override fun now(): Long = System.currentTimeMillis()

    override fun log(message: String, error: Throwable?) {
        Log.w(TAG, message, error)
    }

    companion object {
        /**
         * Must be called on the main thread, which it leaves for the slow
         * parts: making this device's key the first time, and asking what
         * its decoders can do.
         */
        suspend fun create(context: Context, build: AppBuild, scope: CoroutineScope): AndroidPlatform {
            val app = context.applicationContext
            val tokens = AndroidTokenStore(app)
            val store = AndroidStore(app)
            val (identity, capabilities) = withContext(Dispatchers.IO) {
                store.load()
                val identity = ClientIdentity(
                    fingerprint = AndroidDeviceIdentity.ensureFingerprint(),
                    certificate = AndroidDeviceIdentity.certificate(),
                    privateKey = AndroidDeviceIdentity.privateKey(),
                )
                identity to AndroidCapabilityProbe(app, CapabilityProfile.phoneBaseline()).probe()
            }
            return AndroidPlatform(app, build, identity, capabilities, store, tokens, scope)
        }
    }
}

private class AndroidStore(context: Context) : KeyValueStore {
    private val prefs = context.getSharedPreferences("swarm", Context.MODE_PRIVATE)

    /** Waits for the file, so that reading a value later never does. */
    fun load() {
        prefs.all
    }

    override fun get(key: String): String? = prefs.getString(key, null)

    override fun set(key: String, value: String?) {
        prefs.edit().apply { if (value == null) remove(key) else putString(key, value) }.apply()
    }
}
