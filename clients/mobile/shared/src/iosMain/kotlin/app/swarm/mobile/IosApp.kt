package app.swarm.mobile

import androidx.compose.ui.window.ComposeUIViewController
import app.swarm.mobile.platform.*
import app.swarm.mobile.ui.SwarmApp
import app.swarm.tv.app.data.ProblemReportDiagnostics
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.token.TokenStore
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import platform.Foundation.NSDate
import platform.Foundation.timeIntervalSince1970
import platform.UIKit.UIViewController
import kotlinx.serialization.json.jsonPrimitive

/** AVPlayer's conservative common denominator. In particular, MKV, DTS and
 * other formats outside this list must go through the server's HLS encoder. */
internal fun iosCapabilities() = CapabilityProfile(
    containers = listOf("mp4", "hls"),
    videoCodecs = listOf("h264:high@4.1"),
    audioCodecs = listOf("aac", "mp3"),
    maxWidth = 1920,
    maxHeight = 1080,
    maxBitrate = 12_000_000,
)

internal class IosPlatform(
    private val native: IosNative,
    override val device: DeviceFacts,
    serviceUrl: String?,
    override val video: IosEngine,
    override val music: IosEngine,
    scope: CoroutineScope,
) : Platform {
    override val store = object : KeyValueStore {
        override fun get(key: String) = native.read(key)
        override fun set(key: String, value: String?) = native.write(key, value)
    }
    override val tokens = object : TokenStore {
        override suspend fun save(token: String) {
            if (!native.saveToken(token)) throw app.swarm.tv.core.client.StunClientError.Decode(
                "Couldn't save this connection. Unlock your device and try again.",
            )
        }

        override suspend fun load() = native.token()
        override suspend fun clear() {
            native.saveToken(null)
        }
    }
    val path = MutableStateFlow(NetworkState(true, false, null))
    override val network = object : NetworkMonitor {
        override val state = path
    }
    override val discovery = IosDiscovery(native)
    override val pairing = IosPairing(native)
    override val service = serviceUrl?.let { IosService(native) }
    override val servers = IosTransport(native, serviceUrl, device.capabilities, scope)
    override val diagnostics = ProblemReportDiagnostics { "iOS • SWARM ${device.appVersion}" }
    override val showLicenses = native::licenses
    override fun now() = (NSDate().timeIntervalSince1970 * 1000).toLong()
    override fun log(message: String, error: Throwable?) = Unit
}

/** One controller for the lifetime of the process. A size change only lays out
 * the existing Compose view and AVPlayerLayer. */
class IosApp(
    private val native: IosNative,
    video: IosPlayer,
    music: IosPlayer,
    name: String,
    fingerprint: String,
    version: String,
    serviceUrl: String?,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val players = listOf(IosEngine(video), IosEngine(music))
    private val platform = IosPlatform(
        native, DeviceFacts(name, fingerprint, fingerprint, "ios", version, iosCapabilities()),
        serviceUrl, players[0], players[1], scope,
    )
    private val model = AppModel(platform, scope, Dispatchers.Default)
    private var checking: Job? = null
    private var generation = 0L
    private var visible = false

    fun controller(): UIViewController = ComposeUIViewController { SwarmApp(model) }

    fun back() {
        model.back()
    }

    fun foreground() {
        visible = true
        checkNetwork()
    }

    fun background() {
        visible = false
        model.enterBackground()
    }

    fun networkChanged(online: Boolean, mobile: Boolean) {
        checkNetwork()
        platform.path.value = NetworkState(online, mobile, (++generation).toString())
    }

    private fun checkNetwork() {
        players.forEach { it.hold() }
        checking?.cancel()
        checking = scope.launch {
            val proxy = try {
                native.ask("changed", timeout = 60_000).result["proxy"]?.jsonPrimitive?.content
            } catch (error: ConnectionError) {
                null
            }
            if (proxy != "ok" && proxy != "moved") {
                players.forEach { it.restore { "" } }
                model.notices.show("Couldn't restore the connection. Try again.", NoticeKind.ERROR)
            } else {
                players.forEach { it.restore(::renew) }
            }
            if (visible) model.enterForeground()
        }
    }

    // Only the server and peer path survive a change. Never send the previous
    // port or secret back to a player, including artwork and queued tracks.
    private fun renew(previous: String): String {
        val parts = previous.removePrefix("http://127.0.0.1:").split('/', limit = 4)
        if (parts.size != 4 || parts[0].toIntOrNull() == null) return ""
        return native.proxy(parts[2], "/${parts[3]}").orEmpty()
    }

    fun close() {
        model.video.close()
        model.music.close()
        scope.cancel()
    }
}
