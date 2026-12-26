/**
 * Everything the app needs from the device it runs on. Android implements
 * these in androidMain; an iPhone app supplies its own. Tests use fakes.
 */
package app.swarm.mobile.platform

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import app.swarm.tv.app.data.LanPairing
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.ProblemReportDiagnostics
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.ClientResolutionNotification
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.SubtitleTrack
import app.swarm.tv.core.peer.TrackLyrics
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.RegisterDeviceResponse
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.token.TokenStore
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow

/** The device's services, created once per process. */
interface Platform {
    val device: DeviceFacts
    val store: KeyValueStore
    val tokens: TokenStore
    val network: NetworkMonitor
    val discovery: ServerDiscovery
    val pairing: LanPairing

    /** Null when this build has no SWARM service address, which leaves home servers only. */
    val service: SwarmService?
    val servers: ServerTransport
    val video: VideoEngine
    val music: PlayerEngine
    val diagnostics: ProblemReportDiagnostics

    /** Optional platform-specific settings, for example the iOS acknowledgements. */
    val showLicenses: (() -> Unit)? get() = null
    fun now(): Long
    fun log(message: String, error: Throwable? = null)
}

data class DeviceFacts(
    /** What this device is called until its owner renames it, such as "Pixel 9". */
    val defaultName: String,
    val machineId: String,
    val certFingerprint: String,
    /** Sent when registering: `android` or `ios`. */
    val platform: String,
    val appVersion: String,
    val capabilities: CapabilityProfile,
)

/** Small settings and lists. Not encrypted, so never a token or a PIN. */
interface KeyValueStore {
    fun get(key: String): String?

    /** A null [value] removes the key. */
    fun set(key: String, value: String?)
}

data class NetworkState(
    val online: Boolean,
    val mobileData: Boolean,
    /** Changes whenever the device moves to a different network. */
    val id: String?,
)

interface NetworkMonitor {
    val state: StateFlow<NetworkState>
}

/** Servers advertising themselves on the network this device is on. */
private val NO_DISCOVERY_PROBLEM = kotlinx.coroutines.flow.MutableStateFlow<String?>(null)

interface ServerDiscovery {
    val servers: StateFlow<List<LanServer>>
    val problem: StateFlow<String?> get() = NO_DISCOVERY_PROBLEM
    fun start()
    fun stop()
}

/** The SWARM service's REST calls. All throw `StunClientError` on failure. */
interface SwarmService {
    suspend fun createActivation(device: DeviceRegistration, accessToken: String?): CreateActivationResponse
    suspend fun activationStatus(activationId: String, pollToken: String): ActivationStatusResponse
    suspend fun demoAvailable(): Boolean
    suspend fun joinDemo(device: DeviceRegistration): RegisterDeviceResponse
    suspend fun serversOf(accessToken: String, swarmId: String): List<SwarmDevice>
    suspend fun leave(accessToken: String, swarmId: String, deviceId: String)
}

enum class ServiceLink { CONNECTED, UNREACHABLE, REFUSED }

data class LibraryLoad(val entries: List<MergedEntry>, val unreachable: List<SwarmDevice>)

/** [entries] is null when nothing changed. */
data class LibraryChange(val entries: List<MergedEntry>?, val supported: Boolean)

data class PlaybackSource(
    val url: String,
    val mode: PlaybackMode,
    val maxBitrate: Long,
    val sessionId: String,
    val lyrics: TrackLyrics?,
    val subtitles: List<SubtitleTrack>,
)

/**
 * The connection to media servers. It owns the QUIC connections, the
 * signaling session that opens them from away, and the local address the
 * players read from.
 */
interface ServerTransport {
    /** Opens (or replaces) the link that lets servers away from home be reached. */
    suspend fun linkToService(accessToken: String, deviceId: String): ServiceLink
    fun unlinkFromService()

    /** On this network, a connection from outside probably can't be opened. */
    val remoteMayFail: StateFlow<Boolean>

    suspend fun storedLibrary(servers: List<SwarmDevice>): List<MergedEntry>
    suspend fun loadLibrary(servers: List<SwarmDevice>, onProgress: suspend (LibraryLoad) -> Unit): LibraryLoad
    suspend fun nextChange(server: SwarmDevice, all: List<SwarmDevice>): LibraryChange
    suspend fun canReach(server: SwarmDevice): Boolean

    /** What the last failed attempt to reach a server found out. */
    fun lastAttempt(serverId: String): ConnectionAttempt?

    /** A platform can have a more specific reason than the common network evidence. */
    fun failureMessage(server: SwarmDevice, failure: ConnectionFailure): String =
        connectionFailureMessage(failure, server.name)

    /** The network changed: every open connection is useless. */
    suspend fun dropConnections()

    /** A server was just seen on this network, so its direct address goes first. */
    suspend fun preferDirect(serverId: String)

    /** Disconnects from a server and deletes what is stored about its library. */
    suspend fun forget(serverId: String)

    suspend fun preparePlayback(
        server: SwarmDevice,
        entryKey: String,
        startSecs: Long,
        capabilities: CapabilityProfile,
    ): PlaybackSource

    suspend fun stopPlayback(server: SwarmDevice, sessionId: String)
    suspend fun report(server: SwarmDevice, report: ClientErrorReport): Boolean
    suspend fun resolvedProblems(server: SwarmDevice, clientId: String): List<ClientResolutionNotification>
    suspend fun dismissResolvedProblem(server: SwarmDevice, clientId: String, id: Long)
    suspend fun like(server: SwarmDevice, like: LikeToggle)

    /** A local address for something on a server, for this launch only. */
    fun localUrl(serverId: String, path: String): String
}

/** One thing to play. Times are the stream's own, which for HLS starts at the resume point. */
data class PlayerItem(
    val sessionId: String,
    val url: String,
    val hls: Boolean,
    val maxBitrate: Long,
    val title: String,
    val subtitle: String? = null,
    val artworkUrl: String? = null,
    val subtitles: List<SubtitleTrack> = emptyList(),
    /** Languages the viewer chose earlier for this show. English, and no subtitles, otherwise. */
    val audioLanguage: String? = null,
    val subtitleLanguage: String? = null,
)

data class TrackChoice(val id: String, val label: String, val selected: Boolean, val language: String? = null)

data class PlayerStatus(
    val sessionId: String? = null,
    val positionMs: Long = 0,
    /** The stream's own length so far, or `TIME_UNSET_MS`. */
    val durationMs: Long = app.swarm.tv.app.ui.screens.TIME_UNSET_MS,
    /** Playing or about to, as opposed to paused. */
    val playing: Boolean = false,
    val buffering: Boolean = false,
    val audioTracks: List<TrackChoice> = emptyList(),
    val subtitleTracks: List<TrackChoice> = emptyList(),
)

sealed interface PlayerEvent {
    val sessionId: String

    data class Ended(override val sessionId: String) : PlayerEvent

    /** Moved on by itself to the item given to [PlayerEngine.queueNext]. */
    data class Advanced(override val sessionId: String) : PlayerEvent

    /** The server forgot this session, as it does after a long pause. */
    data class SessionExpired(override val sessionId: String) : PlayerEvent

    /** The server stopped answering. The player keeps trying by itself, unless it [gaveUp]. */
    data class ServerLost(override val sessionId: String, val detail: String, val gaveUp: Boolean = false) : PlayerEvent
    data class Failed(override val sessionId: String, val detail: String) : PlayerEvent

    /** Next or previous pressed on the lock screen, a headset or a watch. */
    data class SkipRequested(override val sessionId: String, val forward: Boolean) : PlayerEvent
}

/** A media player. Called on the main thread. */
interface PlayerEngine {
    val status: StateFlow<PlayerStatus>
    val events: SharedFlow<PlayerEvent>

    fun load(item: PlayerItem, startMs: Long, play: Boolean)

    /** What follows the current item without a gap, replacing any earlier choice. */
    fun queueNext(item: PlayerItem?)
    fun play()
    fun pause()
    fun seekTo(positionMs: Long)
    fun repeatCurrent(repeat: Boolean)
    fun selectAudio(id: String)

    /** Null turns subtitles off. */
    fun selectSubtitles(id: String?)

    /**
     * [comingBack]: something else is about to be loaded. The system must go
     * on seeing playback, or it may put the app to sleep in the gap.
     */
    fun stop(comingBack: Boolean = false)
}

interface VideoEngine : PlayerEngine {
    /**
     * The picture. Leaving and re-entering the screen, as rotation does, must
     * not disturb playback. While it plays the screen stays on.
     *
     * [fullScreen] hides the system's own bars. [turnToLandscape] asks for a
     * landscape screen whichever way the device is held.
     */
    @Composable
    fun Picture(modifier: Modifier, fullScreen: Boolean, turnToLandscape: Boolean)
}
