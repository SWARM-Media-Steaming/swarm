/**
 * A device, a SWARM service and media servers that exist only in memory. The
 * app's own code runs unchanged on top of them, here and in androidApp's
 * screen tests, which compile this folder as well.
 */
package app.swarm.mobile.fakes

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import app.swarm.mobile.connect.fingerprint
import app.swarm.mobile.platform.DeviceFacts
import app.swarm.mobile.platform.KeyValueStore
import app.swarm.mobile.platform.LibraryChange
import app.swarm.mobile.platform.LibraryLoad
import app.swarm.mobile.platform.NetworkMonitor
import app.swarm.mobile.platform.NetworkState
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.platform.PlaybackSource
import app.swarm.mobile.platform.PlayerEngine
import app.swarm.mobile.platform.PlayerEvent
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.platform.PlayerStatus
import app.swarm.mobile.platform.ServerDiscovery
import app.swarm.mobile.platform.ServerTransport
import app.swarm.mobile.platform.ServiceLink
import app.swarm.mobile.platform.SwarmService
import app.swarm.mobile.platform.VideoEngine
import app.swarm.tv.app.data.LanPairing
import app.swarm.tv.app.data.LanPairingActivation
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.ProblemReportDiagnostics
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.CatalogMerger
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.ClientResolutionNotification
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.rest.ActivationStatus
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.RegisterDeviceResponse
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmSummary
import app.swarm.tv.core.token.InMemoryTokenStore
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow

val WIFI = NetworkState(online = true, mobileData = false, id = "wifi")
val MOBILE_DATA = NetworkState(online = true, mobileData = true, id = "cell")

/** A server on the network this device is on. */
val STUDIO = LanServer("studio", "Studio Mac", "192.168.1.20", 8543, 8543, "b".repeat(64))

/** A server somewhere else, which only the SWARM service can lead to. */
val CABIN = SwarmDevice(
    deviceId = "cabin",
    name = "Cabin",
    deviceType = DeviceType.SERVER,
    certFingerprint = "c".repeat(64),
    online = true,
    metadata = mapOf("peer_addr" to "203.0.113.7:8543"),
)
val DEMO = CABIN.copy(deviceId = "demo", name = "demo-droplet", certFingerprint = "d".repeat(64))

fun movie(title: String, rating: String? = null) = CatalogEntry(
    entryKey = "movie-$title",
    fingerprint = "movie-$title",
    kind = MediaKind.MOVIE,
    title = title,
    size = 1,
    durationSecs = 5_400.0,
    genres = listOf("Animation"),
    rating = rating,
)

fun song(title: String, number: Int) = CatalogEntry(
    entryKey = "song-$title",
    fingerprint = "song-$title",
    kind = MediaKind.TRACK,
    title = title,
    size = 1,
    durationSecs = 200.0,
    artist = "The Drones",
    album = "Hive",
    trackNumber = number,
)

class FakePlatform : Platform {
    override val device = DeviceFacts(
        defaultName = "Pixel 9",
        machineId = "machine",
        certFingerprint = "a".repeat(64),
        platform = "android",
        appVersion = "1.2.3",
        capabilities = CapabilityProfile.phoneBaseline().copy(maxWidth = 3840, maxHeight = 2160, maxBitrate = 60_000_000),
    )
    override val store = object : KeyValueStore {
        private val values = mutableMapOf<String, String>()
        override fun get(key: String) = values[key]
        override fun set(key: String, value: String?) {
            if (value == null) values -= key else values[key] = value
        }
    }
    override val tokens = InMemoryTokenStore()
    val networkState = MutableStateFlow(WIFI)
    override val network = object : NetworkMonitor {
        override val state = networkState
    }
    val nearby = MutableStateFlow<List<LanServer>>(emptyList())
    override val discovery = object : ServerDiscovery {
        override val servers = nearby
        override fun start() = Unit
        override fun stop() = Unit
    }
    override val pairing = FakePairing()
    override val service = FakeService()
    override val servers = FakeServers()
    override val video = FakeVideoEngine()
    override val music = FakeEngine()
    override val diagnostics = ProblemReportDiagnostics { "" }

    override fun now(): Long = 1_000
    override fun log(message: String, error: Throwable?) = Unit
}

/** The owner's part of adding a server at home: typing the code in, or not. */
class FakePairing : LanPairing {
    var status = "pending"

    override suspend fun fetchServerInfo(host: String, port: Int): Result<LanServer> =
        if (host == STUDIO.host) Result.success(STUDIO) else Result.failure(Exception("Could not reach that address."))

    override suspend fun beginPairing(server: LanServer, deviceName: String, fingerprint: String) =
        Result.success(LanPairingActivation(server.certFingerprint, "12345678", "pairing", "poll", 300))

    override suspend fun pollPairing(server: LanServer, activation: LanPairingActivation) = Result.success(status)
}

class FakeService : SwarmService {
    var givesCodes = true

    /** The sign-in each code was asked for with. */
    val codesFor = mutableListOf<String?>()
    var status = ActivationStatus.PENDING

    /** What the owner's server is called once it approved this device. */
    var approvedInto = SwarmSummary("cabin-list", "Cabin")
    var demoUp = false
    var joinError: StunClientError? = null

    /** The devices on each list. An unknown list is one this device was taken off. */
    val lists = mutableMapOf<String, List<SwarmDevice>>()
    val left = mutableListOf<String>()

    override suspend fun createActivation(device: DeviceRegistration, accessToken: String?): CreateActivationResponse {
        if (!givesCodes) throw StunClientError.Network("no route")
        codesFor += accessToken
        return CreateActivationResponse("activation", "87654321", "poll", "token", "2030-01-01T00:00:00Z")
    }

    override suspend fun activationStatus(activationId: String, pollToken: String) =
        ActivationStatusResponse(status, "phone", approvedInto, "2030-01-01T00:00:00Z")

    override suspend fun demoAvailable() = demoUp

    override suspend fun joinDemo(device: DeviceRegistration): RegisterDeviceResponse {
        joinError?.let { throw it }
        return RegisterDeviceResponse("demo-token", "phone", SwarmSummary("demo-list", "demo"))
    }

    override suspend fun serversOf(accessToken: String, swarmId: String): List<SwarmDevice> =
        lists[swarmId] ?: throw StunClientError.Api(403, "forbidden", "not a member")

    override suspend fun leave(accessToken: String, swarmId: String, deviceId: String) {
        left += swarmId
    }
}

class FakeServers : ServerTransport {
    /** What each server holds, by its certificate. */
    val libraries = mutableMapOf<String, List<CatalogEntry>>()

    /** While set, no server's library arrives until this completes. */
    var libraryGate: CompletableDeferred<Unit>? = null

    /** Servers that can't be reached, by certificate, and what trying found out. */
    val outOfReach = mutableMapOf<String, ConnectionAttempt>()

    /** What each playback session was asked for. */
    val asked = mutableListOf<CapabilityProfile>()
    val startedAtSecs = mutableListOf<Long>()
    val stopped = mutableListOf<String>()
    val reports = mutableListOf<ClientErrorReport>()
    private val byId = mutableMapOf<String, String>()

    override val remoteMayFail = MutableStateFlow(false)
    override suspend fun linkToService(accessToken: String, deviceId: String) = ServiceLink.CONNECTED
    override fun unlinkFromService() = Unit
    override suspend fun storedLibrary(servers: List<SwarmDevice>) = emptyList<MergedEntry>()

    override suspend fun loadLibrary(servers: List<SwarmDevice>, onProgress: suspend (LibraryLoad) -> Unit): LibraryLoad {
        servers.forEach { byId[it.deviceId] = it.fingerprint }
        libraryGate?.await()
        val (lost, found) = servers.partition { it.fingerprint in outOfReach }
        val manifests = found.associate { it.deviceId to CatalogManifest("v1", libraries[it.fingerprint].orEmpty()) }
        return LibraryLoad(CatalogMerger.merge(manifests), lost)
    }

    override suspend fun nextChange(server: SwarmDevice, all: List<SwarmDevice>): LibraryChange = awaitCancellation()
    override suspend fun canReach(server: SwarmDevice) = false

    /** Answers a server's small questions. An older server knows none of them. */
    var answers: (SwarmDevice, String) -> Int? = { _, _ -> 404 }
    override suspend fun ask(server: SwarmDevice, path: String): Int? = answers(server, path)
    override fun lastAttempt(serverId: String): ConnectionAttempt? = byId[serverId]?.let(outOfReach::get)
    override suspend fun dropConnections() = Unit
    override suspend fun preferDirect(serverId: String) = Unit
    override suspend fun forget(serverId: String) = Unit

    override suspend fun preparePlayback(
        server: SwarmDevice,
        entryKey: String,
        startSecs: Long,
        capabilities: CapabilityProfile,
    ): PlaybackSource {
        if (server.fingerprint in outOfReach) throw Exception("no route")
        asked += capabilities
        startedAtSecs += startSecs
        val id = "session-${asked.size}"
        return PlaybackSource("http://127.0.0.1/$id", PlaybackMode.DIRECT, capabilities.maxBitrate, id, null, emptyList())
    }

    override suspend fun stopPlayback(server: SwarmDevice, sessionId: String) {
        stopped += sessionId
    }

    override suspend fun report(server: SwarmDevice, report: ClientErrorReport): Boolean {
        reports += report
        return true
    }

    override suspend fun resolvedProblems(server: SwarmDevice, clientId: String) = emptyList<ClientResolutionNotification>()
    override suspend fun dismissResolvedProblem(server: SwarmDevice, clientId: String, id: Long) = Unit
    override suspend fun like(server: SwarmDevice, like: LikeToggle) = Unit
    override fun localUrl(serverId: String, path: String) = "http://127.0.0.1/$serverId$path"
}

/** Plays nothing, but says it does. [reach] moves it along. */
open class FakeEngine : PlayerEngine {
    override val status = MutableStateFlow(PlayerStatus())
    override val events = MutableSharedFlow<PlayerEvent>(extraBufferCapacity = 8)
    val loaded = mutableListOf<PlayerItem>()

    fun reach(positionMs: Long) {
        status.value = status.value.copy(positionMs = positionMs)
    }

    override fun load(item: PlayerItem, startMs: Long, play: Boolean) {
        loaded += item
        status.value = PlayerStatus(item.sessionId, startMs, playing = play)
    }

    override fun queueNext(item: PlayerItem?) = Unit
    override fun play() {
        status.value = status.value.copy(playing = true)
    }

    override fun pause() {
        status.value = status.value.copy(playing = false)
    }

    override fun seekTo(positionMs: Long) = reach(positionMs)
    override fun repeatCurrent(repeat: Boolean) = Unit
    override fun selectAudio(id: String) = Unit
    override fun selectSubtitles(id: String?) = Unit
    override fun stop(comingBack: Boolean) {
        status.value = PlayerStatus()
    }
}

class FakeVideoEngine : FakeEngine(), VideoEngine {
    @Composable
    override fun Picture(modifier: Modifier, fullScreen: Boolean, turnToLandscape: Boolean) = Box(modifier)
}
