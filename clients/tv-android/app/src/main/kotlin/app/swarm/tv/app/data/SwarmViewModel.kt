package app.swarm.tv.app.data

import android.util.Log
import android.os.SystemClock
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.swarm.tv.app.FrozenPlayers
import app.swarm.tv.app.ResumeAfterRestart
import app.swarm.tv.app.ui.screens.CatalogPageCache
import app.swarm.tv.app.ui.screens.prepareCatalogPage
import app.swarm.tv.core.catalog.ArtistGroup
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.PunchFallback
import app.swarm.tv.core.catalog.SeasonGroup
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.catalog.RepeatMode
import app.swarm.tv.core.catalog.ShuffleMode
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.client.SignalingClient
import app.swarm.tv.core.client.StunApiClient
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.peer.BuzzRequest
import app.swarm.tv.core.peer.BuzzResponse
import app.swarm.tv.core.peer.BuzzChoice
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.TrackLyrics
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.RegisterDeviceResponse
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmSummary
import app.swarm.tv.core.token.TokenStore
import app.swarm.tv.core.watch.WatchState
import app.swarm.tv.core.watch.WatchStateStore
import app.swarm.tv.core.watch.getForEntry
import app.swarm.tv.core.watch.stateFor
import java.net.InetAddress
import java.net.InetSocketAddress
import java.util.IdentityHashMap
import java.util.UUID
import java.security.PrivateKey
import java.security.cert.X509Certificate
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.random.Random

enum class ClientNotificationKind { SUCCESS, WARNING, ERROR }

private const val BROWSE_PREVIEW_DURATION_SECS = 30L
private const val DASHBOARD_PRESENCE_REFRESH_MS = 10_000L

/**
 * Whole-operation ceiling for [SwarmViewModel.browseCatalog]'s network
 * refresh. `CatalogSession.refresh` already bounds each individual
 * connect and each manifest-fetch attempt and retries a few times, so this
 * is only the final backstop against the entire sequence hanging. Raised
 * from 30s (issue #100): 30s could expire mid-way through the retry loop on
 * a slow first connect, turning a blip that a manual retry cleared
 * instantly into a hard error. */
private const val CATALOG_LOAD_TIMEOUT_MS = 45_000L

/** How long one of several servers may take of [CATALOG_LOAD_TIMEOUT_MS].
 * Being shorter, it ends one that never answers without failing the rest. */
private const val CATALOG_SERVER_TIMEOUT_MS = 40_000L
const val TESTING_PAIRING_CODE = "00000000"
private const val TESTING_MODE_DURATION_MS = 10 * 60 * 1000L

/** Buffering while a session's stream first fills is normal and expected, so
 * the shared toast surface stays silent for this long after a session is
 * actually shown (Resume on a Continue Watching cover, the player appearing,
 * or a replacement load entering [UiState.PlaybackLoading]) before
 * [SwarmViewModel.reportPlaybackBuffering] resumes reporting genuine
 * mid-playback rebuffers (#357). */
private const val INITIAL_BUFFERING_NOTIFICATION_SUPPRESSION_MS = 10_000L

data class ClientNotification(
    val message: String,
    val kind: ClientNotificationKind,
)

data class TestingModeStatus(
    val remainingSeconds: Long,
    val pairingCode: String = TESTING_PAIRING_CODE,
)

/** One inline browse preview negotiated through the normal,
 * authenticated playback path. [released] means its player has frozen the
 * final frame and the server-side stream reservation is already gone. */
data class BrowsePreview(
    val entryKey: String,
    val url: String,
    val maxBitrate: Long,
    val seekPositionSecs: Long,
    val serverId: String,
    val sessionId: String,
    val released: Boolean = false,
)

private data class PendingPlaybackReplacement(
    val requestGeneration: Long,
    val player: UiState.Player,
)

/** Everything that holds a copy of the library, and so can lead back to it. */
private class LibraryHolders(
    val screen: UiState,
    val music: UiState.Player?,
    val starting: PendingPlaybackReplacement?,
) {
    /** The library behind whatever screen is up, if one is open. */
    val open: UiState.Catalog?
        // Between two streams the screen itself holds nothing.
        get() = (starting?.player?.takeIf { screen == UiState.PlaybackLoading } ?: screen).heldCatalog()

    fun map(change: (UiState) -> UiState) = LibraryHolders(
        change(screen),
        music?.let { change(it) as UiState.Player },
        starting?.let { it.copy(player = change(it.player) as UiState.Player) },
    )

    fun sameAs(other: LibraryHolders) =
        screen === other.screen && music === other.music && starting === other.starting
}

/** A next-episode (or next-track) session negotiated ahead of time.
 *
 * For episodes [PlayerScreen] prepares this URL in a paused ExoPlayer while
 * the finished episode's Continue prompt is visible. For tracks (#160) the
 * hoisted music player appends it as a second playlist item so ExoPlayer
 * transitions to it with no re-buffer — the server negotiation and the
 * initial buffering are both already done when the current song ends. */
data class PreparedEpisodePlayback(
    val url: String,
    val title: String,
    val playbackMode: PlaybackMode,
    val fingerprint: String,
    val resumePositionSecs: Double,
    val positionOffsetSecs: Double,
    val maxBitrate: Long,
    val mediaDurationSecs: Double?,
    val entry: MergedEntry,
    val nextEntry: MergedEntry?,
    val serverId: String,
    val sessionId: String,
    val subtitles: List<app.swarm.tv.core.peer.SubtitleTrack> = emptyList(),
    val lyrics: TrackLyrics? = null,
    val onHomeNetwork: Boolean = false,
)

sealed class UiState {
    /**
     * The real initial state — shown only until [SwarmViewModel.restoreSession]
     * decides whether there's a saved session to resume. Real bug, found
     * live: this used to start straight at the old landing page and only switch
     * away from it once a *successful* restore completed. [Loading] remains
     * on screen only while persisted SWARM/LAN state is read; a new TV then
     * opens the same [Dashboard] used by connected TVs, in connection-setup
     * mode, instead of going through a separate landing page.
     */
    data object Loading : UiState()
    /**
     * A media session is being replaced (next episode, an out-of-buffer
     * seek, or recovery after an extended pause). This stays separate from
     * [Loading] so playback handoffs can keep a plain video backdrop while
     * their progress is reported through the shared toast surface.
     */
    data object PlaybackLoading : UiState()
    /**
     * Shown the instant a fresh play is requested from a browse/detail screen
     * — most visibly a "Continue Watching" tap — so the frozen catalog is
     * immediately replaced by a pause-style cover (title + artwork, and a
     * Resume button when [startPaused]) while the server session is negotiated
     * behind it. Distinct from [PlaybackLoading], which backs the mid-playback
     * handoffs (next episode, out-of-buffer seek, post-pause recovery) that
     * deliberately keep a plain video backdrop and report progress through the
     * shared toast surface.
     *
     * When negotiation finishes first for a plain play, this swaps to the real
     * [Player] with no visible seam. For a "Continue Watching" ([startPaused])
     * start the negotiated session is instead held in [prepared] and this
     * cover stays up until the viewer presses Resume — so they never see a
     * second, identical pause screen appear on its own (#211). Pressing Resume
     * before negotiation finishes flips [resumeRequested] and playback begins
     * the instant the session is ready.
     */
    data class PreparingPlayback(
        val entry: MergedEntry,
        val title: String,
        val artworkUrl: String?,
        val previous: UiState,
        /** A "Continue Watching" style start: negotiation opens the player
         * paused, so this cover offers a Resume button. A plain play shows
         * only a preparing indicator. */
        val startPaused: Boolean,
        val resumeRequested: Boolean = false,
        /** A [startPaused] negotiation that completed before the viewer pressed
         * Resume: the session is ready and parked here while this cover stays
         * up. Committed by [resumeFromPreparingPlayback]; released by
         * [cancelPlaybackPreparation]/[stopAllStreaming] if they walk away. */
        val prepared: Player? = null,
    ) : UiState()
    data class ConnectingDemo(val previous: Dashboard, val error: String? = null) : UiState()
    data class Dashboard(
        /** Every server this TV can use, whether or not it can be reached right now. */
        val devices: List<SwarmDevice>,
        /** Nothing has approved this TV yet. */
        val connectionSetup: Boolean = false,
        /** The last roster fetch failed, so the SWARM service itself could not
         * be reached. Distinct from a server being offline: with the service
         * down every server is unknowable through it, and the dashboard must
         * say that. */
        val serviceUnreachable: Boolean = false,
        val demoAvailable: Boolean = false,
    ) : UiState()
    data class Settings(
        val deviceName: String,
        val busy: Boolean = false,
        val error: String? = null,
        /** Every distinct genre currently in the last-browsed catalog — backs Kid Mode's genre allow-list picker. Empty until [browseCatalog] has actually run once (Settings is only ever reached from [Dashboard], before that) — the picker degrades to "no genre restriction available yet" rather than erroring. */
        val availableGenres: List<String> = emptyList(),
    ) : UiState()
    data class Catalog(
        /** The servers this library comes from, at the address each is reached on. */
        val devices: List<SwarmDevice>,
        /** What the dashboard listed, restored when returning to it. */
        val dashboardDevices: List<SwarmDevice> = devices,
        val entries: List<MergedEntry> = emptyList(),
        val loading: Boolean = true,
        /** [loading] with no saved library to show meanwhile. */
        val firstLoad: Boolean = false,
        val unreachable: List<SwarmDevice> = emptyList(),
        val playbackError: String? = null,
        /** The Kid Mode rules [entries] were filtered with, so nothing prepared under others is shown. */
        val restriction: KidModeSettings? = null,
    ) : UiState()
    data class Buzz(
        val catalog: Catalog,
        val serverId: String,
        val response: BuzzResponse? = null,
        val loading: Boolean = true,
        val error: String? = null,
    ) : UiState()
    /** Music: Top Rated/Recently Added row or a genre sub-shelf -> here (grouped) -> [ArtistAlbums]. [title] is the originating shelf name shown at the top of the grid (#353). [scopedToGenre] keeps a live catalog delta on that genre even when the name collides with "Music". */
    data class ArtistShelf(val catalog: Catalog, val artists: List<ArtistGroup>, val title: String, val scopedToGenre: Boolean = false) : UiState()
    /** One artist's albums; [AlbumScreen] handles focus between albums and tracks locally.
     * [genreScope] is inherited from a genre Browse All shelf so catalog
     * deltas do not introduce albums outside that genre. */
    data class ArtistAlbums(
        val previous: UiState,
        val catalog: Catalog,
        val artists: List<ArtistGroup>,
        val artist: ArtistGroup,
        /** Album to open straight to the track list of — set when Back from
         * the music player returns here while a track from [artist] is
         * playing (#160). A plain open focuses the album list. */
        val initialAlbum: String? = null,
        val genreScope: String? = null,
    ) : UiState()
    /** Movies: Top Rated/Recently Added row or a genre sub-shelf -> here ("Browse all") -> [MovieDetail]. [title] is the originating shelf name shown at the top of the grid (#353). [scopedToGenre] keeps a live catalog delta on that genre even when the name collides with "Movies". */
    data class MovieShelf(val catalog: Catalog, val movies: List<MergedEntry>, val title: String, val scopedToGenre: Boolean = false) : UiState()
    /** Movies: Movies row or [MovieShelf] -> here (detail before play) -> [Player]. [previous] is whichever of those it was opened from, so Back returns to the right one — same reasoning as [Player.previous]. */
    data class MovieDetail(
        val previous: UiState,
        val entry: MergedEntry,
        val extras: List<MergedEntry> = emptyList(),
    ) : UiState()
    /** Shows: Top Rated/Recently Added row or a genre sub-shelf -> here (grouped) -> [ShowSeasons]. [title] is the originating shelf name shown at the top of the grid (#353). [scopedToGenre] keeps a live catalog delta on that genre even when the name collides with "Shows". */
    data class ShowShelf(val catalog: Catalog, val shows: List<ShowGroup>, val title: String, val scopedToGenre: Boolean = false) : UiState()
    /** One show's seasons; [SeasonScreen] shows them as a two-pane season list + episode list (#495). [selectedSeason] is non-null while focus is in the episode pane.
     * [genreScope] is inherited from a genre Browse All shelf so catalog
     * deltas do not introduce episodes outside that genre. */
    data class ShowSeasons(
        val previous: UiState,
        val catalog: Catalog,
        val shows: List<ShowGroup>,
        val show: ShowGroup,
        val selectedSeason: SeasonGroup? = null,
        val genreScope: String? = null,
        /** Episode to focus when this screen opens: the one just played, or
         * the one paused when the viewer pressed the pause screen's Seasons
         * button. Null focuses the season's first episode. */
        val focusEpisodeFingerprint: String? = null,
    ) : UiState()
    data class Player(
        val url: String,
        val title: String,
        val playbackMode: PlaybackMode,
        val fingerprint: String,
        val resumePositionSecs: Double,
        val positionOffsetSecs: Double,
        val maxBitrate: Long,
        val mediaDurationSecs: Double?,
        /** The entry actually playing — needed by [nextEpisode]-driven Continue/autoplay. */
        val entry: MergedEntry,
        /** Precomputed at negotiation time: the next episode if [entry] is an Episode and one follows it, else null. */
        val nextEntry: MergedEntry?,
        /**
         * The exact screen [play] was called from — [Catalog] if played
         * from the flat shelf, or the originating [MovieDetail]/
         * [ArtistAlbums]/[ShowSeasons] otherwise, so Back returns to where
         * the user actually was instead of always the top-level catalog.
         * Real bug, found live: this used to be typed as plain [Catalog]
         * (every `play` call site unwrapped its own nested state down to
         * just the embedded catalog before storing it here), so leaving
         * playback from three levels deep in Show/Artist browsing always
         * dropped the user back at the flat browse page. See
         * [embeddedCatalog] for how the pieces that still need a plain
         * [Catalog] (device lookup, next-episode lookup) get it back out.
         */
        val previous: UiState,
        /** Which server negotiated [sessionId] — both needed to release its bandwidth reservation on exit, see [SwarmViewModel.releasePlaybackSession]. */
        val serverId: String,
        val sessionId: String,
        val lyrics: TrackLyrics? = null,
        val subtitles: List<app.swarm.tv.core.peer.SubtitleTrack> = emptyList(),
        /** Locally ranked movies and one representative episode per show for the pause screen. */
        val recommendations: List<MergedEntry> = emptyList(),
        /** Populated after an episode ends while the Continue countdown is
         * visible. Its server session and client buffer must be released if
         * the viewer cancels instead of continuing. */
        val preloadedNext: PreparedEpisodePlayback? = null,
        /** The ended session is released before [preloadedNext] is negotiated
         * so a one-slot server can reserve the next stream immediately. */
        val sessionReleased: Boolean = false,
        /** Set by a "Continue Watching" tap so [PlayerScreen] opens straight
         * into its paused overlay instead of autoplaying — see that param's
         * own doc comment. */
        val startPaused: Boolean = false,
        /**
         * Tracks only: a stable id for one continuous listening session
         * that survives auto-advancing from track to track. The hoisted
         * music `ExoPlayer` in `SwarmApp` is keyed on this rather than
         * [sessionId], so promoting a [preloadedNext] track keeps the same
         * player instance and its already-buffered next item — that is what
         * makes song-to-song transitions seamless (#160). A fresh play from
         * a browse screen starts a new queue id; [playNext] carries it
         * forward. Null for movies/episodes.
         */
        val musicQueueId: String? = null,
        /** Negotiated over the home network, so video may start at its best quality. */
        val onHomeNetwork: Boolean = false,
    ) : UiState()
}

/** Technical detail goes to the server's client errors, not on the TV. */
private const val PLAYBACK_FAILED_MESSAGE = "This couldn't be played."
private const val RESUME_AFTER_RESTART_TIMEOUT_MS = 60_000L
/** Freezing again within this time of a restart is not resumed by itself. */
private const val FROZEN_AGAIN_WINDOW_MS = 120_000L
private const val KID_MODE_BLOCKED_MESSAGE = "Family mode does not allow that title."

private fun ShowGroup.episodes(): List<MergedEntry> = seasons.flatMap { it.episodes }

private fun ArtistGroup.tracks(): List<MergedEntry> = albums.flatMap { it.tracks }

private const val DEMO_RETRY_FIRST_MS = 1_000L
private const val DEMO_RETRY_MAX_MS = 30_000L

private fun connectionSetupDashboard() = UiState.Dashboard(devices = emptyList(), connectionSetup = true)

/** The [UiState.Catalog] embedded in any screen built on top of it — every browse/detail state carries one. */
private fun UiState.embeddedCatalog(): UiState.Catalog? = when (this) {
    is UiState.Catalog -> this
    is UiState.ArtistShelf -> catalog
    is UiState.ArtistAlbums -> catalog
    is UiState.MovieShelf -> catalog
    is UiState.MovieDetail -> previous.embeddedCatalog()
    is UiState.ShowShelf -> catalog
    is UiState.Buzz -> catalog
    is UiState.ShowSeasons -> catalog
    else -> null
}

/** Where the pause screen's Seasons button goes for [player]: the paused
 * episode's show, on the season holding it, with it focused. The show is
 * found by the episode itself rather than by title, since show names are
 * canonicalized when grouped. Null (no button) for anything that is not an
 * episode of a browsable show. */
internal fun showSeasonsTarget(player: UiState.Player): UiState.ShowSeasons? {
    if (player.entry.entry.kind != MediaKind.EPISODE) return null
    val fingerprint = player.entry.fingerprint
    fun SeasonGroup.holdsPausedEpisode() = episodes.any { it.fingerprint == fingerprint }
    val origin = player.previous
    if (origin is UiState.ShowSeasons) {
        val season = origin.show.seasons.firstOrNull { it.holdsPausedEpisode() }
        if (season != null) {
            return origin.copy(selectedSeason = season, focusEpisodeFingerprint = fingerprint)
        }
    }
    val catalog = origin.embeddedCatalog() ?: return null
    val shows = CatalogGrouping.browsableShows(catalog.entries)
    val show = shows.firstOrNull { show -> show.seasons.any { it.holdsPausedEpisode() } } ?: return null
    return UiState.ShowSeasons(
        // Back from seasons returns to the shelf/catalog the viewer came
        // from, or the catalog for any other origin (Buzz, Watchlist...).
        previous = if (origin is UiState.Catalog || origin is UiState.ShowShelf) origin else catalog,
        catalog = catalog,
        shows = shows,
        show = show,
        selectedSeason = show.seasons.first { it.holdsPausedEpisode() },
        focusEpisodeFingerprint = fingerprint,
    )
}

/** The originating Browse All genre remains the playback queue boundary. */
private fun UiState.playbackGenreScope(kind: MediaKind): String? = when (this) {
    is UiState.ArtistAlbums -> genreScope.takeIf { kind == MediaKind.TRACK }
    is UiState.ShowSeasons -> genreScope.takeIf { kind == MediaKind.EPISODE }
    else -> null
}

private fun playbackQueueEntries(
    previousScreen: UiState,
    entries: List<MergedEntry>,
    kind: MediaKind,
): List<MergedEntry> = entriesForGenreScope(entries, previousScreen.playbackGenreScope(kind))

/**
 * Screens that show hover-preview-eligible browse cards: the browse page
 * itself and the three "Browse All" full grids (#159). Hover previews are
 * negotiated/released against this catalog's devices regardless of which of
 * those the user is currently on.
 */
private fun UiState.browsePreviewCatalog(): UiState.Catalog? = when (this) {
    is UiState.Catalog -> this
    is UiState.MovieShelf -> catalog
    is UiState.ShowShelf -> catalog
    is UiState.ArtistShelf -> catalog
    else -> null
}

/** The library this screen holds a copy of, including screens that wrap their
 * browse origin for playback transitions. */
private fun UiState.heldCatalog(): UiState.Catalog? = when (this) {
    is UiState.Player -> previous.embeddedCatalog()
    is UiState.PreparingPlayback -> previous.embeddedCatalog()
    else -> embeddedCatalog()
}

/**
 * Onboarding, swarm-dashboard, merged-catalog, and playback state.
 * Registration is fully wired (real network calls against a real STUN
 * server, real encrypted token storage, a real device identity
 * fingerprint). Right after registration, also opens a [SignalingClient]
 * session and wires it into [catalogSession] as a [PunchFallback] —
 * best-effort, same as `ServerCore`'s `establish_signaling` (Rust): a
 * device with no working signaling session still reaches LAN servers via
 * `peer_addr` fine, it just can't fall back to a hole-punched connection
 * for one that isn't directly reachable. The servers this TV uses are
 * independent of each other (see [mergeRosters]); [browseCatalog] connects to
 * every one of them (direct first, punched fallback second — see
 * `CatalogSession`) and merges their catalogs; [play] streams the chosen
 * entry through the same session's loopback proxy. `clientCertificate`/
 * `clientKey` are this device's own identity — `AndroidDeviceIdentity`'s
 * `AndroidKeyStore`-backed cert/key on the shipped app, an in-memory one in
 * tests — the mTLS credential a peer's `RosterClientVerifier` checks
 * against the swarm roster it already trusts. [watchStateStore] backs
 * resume/watched state, keyed by each entry's cross-server fingerprint —
 * see [play] and [savePlaybackPosition].
 */
class SwarmViewModel(
    private val tokenStore: TokenStore,
    private val machineId: String,
    primaryCertFingerprint: String,
    primaryClientCertificate: X509Certificate,
    primaryClientKey: PrivateKey,
    private val watchStateStore: WatchStateStore,
    private val watchlistStore: AndroidWatchlistStore,
    private val connectionStore: AndroidConnectionStore,
    private val likedEntriesStore: AndroidLikedEntriesStore,
    private val kidModeStore: AndroidKidModeStore,
    private val clientNotificationStore: AndroidClientNotificationStore,
    private val lanDiscovery: LanDiscoveryManager,
    private val lanConnectionStore: AndroidLanConnectionStore,
    private val disconnectedServerStore: AndroidDisconnectedServerStore,
    private val catalogCache: AndroidCatalogCache,
    private val rendezvousUrl: String,
    private val problemReportDiagnostics: ProblemReportDiagnostics,
    /** This device's real decoder/display capabilities, probed once at
     * startup. Sent with every playback negotiation so the server only
     * transcodes what this hardware genuinely cannot play. Defaults to the
     * conservative baseline for tests and until the probe completes. */
    private val playbackCapabilities: CapabilityProfile = CapabilityProfile.fireTvBaseline(),
    private val testingModeAvailable: Boolean = false,
    private val initialTestingToken: String? = null,
    private val testingIdentityProvider: (() -> ClientIdentity)? = null,
    private val clearTestingIdentity: () -> Unit = {},
    private val resumeAfterRestart: ResumeAfterRestart? = null,
) : ViewModel() {
    private val primaryIdentity = ClientIdentity(
        primaryCertFingerprint,
        primaryClientCertificate,
        primaryClientKey,
    )
    private var activeIdentity = primaryIdentity
    private val certFingerprint: String get() = activeIdentity.fingerprint
    private val clientCertificate: X509Certificate get() = activeIdentity.certificate
    private val clientKey: PrivateKey get() = activeIdentity.privateKey
    private val _state = MutableStateFlow<UiState>(UiState.Loading)
    private val logTag = "SwarmViewModel"
    val state: StateFlow<UiState> = _state.asStateFlow()

    private val _notifications = MutableSharedFlow<ClientNotification>(extraBufferCapacity = 32)
    val notifications: SharedFlow<ClientNotification> = _notifications.asSharedFlow()

    private val _testingMode = MutableStateFlow<TestingModeStatus?>(null)
    val testingMode: StateFlow<TestingModeStatus?> = _testingMode.asStateFlow()

    private fun notify(message: String, kind: ClientNotificationKind) {
        _notifications.tryEmit(ClientNotification(message, kind))
    }

    val lanServers: StateFlow<List<LanServer>> = lanDiscovery.servers
    private val _lanPairingBusy = MutableStateFlow(false)
    val lanPairingBusy: StateFlow<Boolean> = _lanPairingBusy.asStateFlow()
    private val _firstLibraryLoad = MutableStateFlow(false)
    /** A server on this network is being connected to whose library this TV has never loaded. */
    val firstLibraryLoad: StateFlow<Boolean> = _firstLibraryLoad.asStateFlow()
    private val _lanPairingActivation = MutableStateFlow<LanPairingActivation?>(null)
    val lanPairingActivation: StateFlow<LanPairingActivation?> = _lanPairingActivation.asStateFlow()
    /** Server resolved through manual IP entry, awaiting the user's tap to pair. */
    private val _manualLanServer = MutableStateFlow<LanServer?>(null)
    val manualLanServer: StateFlow<LanServer?> = _manualLanServer.asStateFlow()
    private val _lanError = MutableStateFlow<String?>(null)
    val lanError: StateFlow<String?> = _lanError.asStateFlow()
    private val _pairedLanFingerprints = MutableStateFlow<Set<String>>(emptySet())
    val pairedLanFingerprints: StateFlow<Set<String>> = _pairedLanFingerprints.asStateFlow()
    private val _pairedLanServers = MutableStateFlow<List<LanServer>>(emptyList())
    val pairedLanServers: StateFlow<List<LanServer>> = _pairedLanServers.asStateFlow()
    private val _disconnectedServerFingerprints = MutableStateFlow<Set<String>>(emptySet())
    val disconnectedServerFingerprints: StateFlow<Set<String>> = _disconnectedServerFingerprints.asStateFlow()
    /** Servers that couldn't be reached the last time the library was loaded. */
    private val _unreachableServerFingerprints = MutableStateFlow<Set<String>>(emptySet())
    val unreachableServerFingerprints: StateFlow<Set<String>> = _unreachableServerFingerprints.asStateFlow()

    /** In-memory mirror of [likedEntriesStore], loaded once in [init] — see that store's own doc comment for why the UI never reads through it directly. */
    private val _likedFingerprints = MutableStateFlow<Set<String>>(emptySet())
    val likedFingerprints: StateFlow<Set<String>> = _likedFingerprints.asStateFlow()

    /** Playback history is loaded as a map so the home shelves never perform per-card disk reads. */
    private val _watchStates = MutableStateFlow<Map<String, WatchState>>(emptyMap())
    val watchStates: StateFlow<Map<String, WatchState>> = _watchStates.asStateFlow()
    /**
     * Save callbacks can share a wall-clock millisecond (especially during
     * episode handoff/background teardown). Give each callback a strictly
     * increasing timestamp so asynchronous persistence retains their order.
     */
    private var lastWatchStateUpdatedAt = 0L

    /** Movie/show watchlist membership, persisted locally and updated optimistically. */
    private val _watchlistKeys = MutableStateFlow<Set<String>>(emptySet())
    val watchlistKeys: StateFlow<Set<String>> = _watchlistKeys.asStateFlow()

    /** The rules every held copy of the library is filtered by. Only [applyKidModeRules] changes them, once those copies are ready to change too. */
    private val _kidModeSettings = MutableStateFlow<KidModeSettings?>(null)
    val kidModeSettings: StateFlow<KidModeSettings?> = _kidModeSettings.asStateFlow()

    private val _resolvedProblemNotifications = MutableStateFlow<List<ResolvedProblemNotification>>(emptyList())
    val resolvedProblemNotifications: StateFlow<List<ResolvedProblemNotification>> = _resolvedProblemNotifications.asStateFlow()

    /** The last successfully-browsed catalog's genres — see [UiState.Settings.availableGenres]'s doc comment for why this can't just be read off [UiState.Settings] itself. */
    private var lastKnownGenres: List<String> = emptyList()
    /** Unfiltered catalog snapshot used to decide when every real episode of a watchlisted show has been watched. */
    private var latestCatalogEntries: List<MergedEntry> = emptyList()
    /** Counts the catalogs received and applied, so an older one never replaces a newer one. */
    private var catalogReceived = 0
    private var catalogApplied = 0
    private var latestCatalogGeneration = 0
    private val catalogApplyLock = Mutex()
    internal val catalogPages = CatalogPageCache()

    /** Music-only "keep playing but pick something else" mode — see [CatalogGrouping.nextTrack] and [toggleShuffle]. */
    private val _shuffleMode = MutableStateFlow(ShuffleMode.OFF)
    val shuffleMode: StateFlow<ShuffleMode> = _shuffleMode.asStateFlow()

    /** Music-only repeat button state — see [RepeatMode] and [toggleRepeat]. */
    private val _repeatMode = MutableStateFlow(RepeatMode.OFF)
    val repeatMode: StateFlow<RepeatMode> = _repeatMode.asStateFlow()

    /** Non-null exactly when a track is playing in the background after [minimizePlayback] — see [activePlayerSession]. */
    private val _minimizedPlayer = MutableStateFlow<UiState.Player?>(null)
    val minimizedPlayer: StateFlow<UiState.Player?> = _minimizedPlayer.asStateFlow()

    private val _browsePreview = MutableStateFlow<BrowsePreview?>(null)
    val browsePreview: StateFlow<BrowsePreview?> = _browsePreview.asStateFlow()
    private val _lastReleasedPlaybackSession = MutableStateFlow<String?>(null)
    val lastReleasedPlaybackSession: StateFlow<String?> = _lastReleasedPlaybackSession.asStateFlow()
    private val _transportRecoveryGeneration = MutableStateFlow(0L)
    val transportRecoveryGeneration: StateFlow<Long> = _transportRecoveryGeneration.asStateFlow()
    private var requestedBrowsePreview: MergedEntry? = null
    private var browsePreviewWorker: Job? = null
    private var browsePreviewReleaseJob: Job? = null
    private var browsePreviewCatalog: UiState.Catalog? = null
    /** Parent of one server-held catalog change poll per connected server. */
    private var catalogUpdatesJob: Job? = null

    private var client: StunApiClient? = null
    private var accessToken: String? = null
    private var deviceId: String? = null
    private var signaling: SignalingClient? = null
    private var demoJob: Job? = null
    private var lanPairingJob: Job? = null
    private var testingModeTimerJob: Job? = null
    private var testingPairingJob: Job? = null
    private var testingToken: String? = null
    private var testingActivation: Pair<LanServer, LanPairingActivation>? = null
    private val testingAttemptedFingerprints = mutableSetOf<String>()
    /** Serializes play/skip/autoplay negotiation so repeated callbacks cannot reserve duplicate server sessions. */
    private var playbackNegotiationJob: Job? = null
    /** Invalidates a negotiation without cancelling its server response, allowing a
     * late-created reservation to be explicitly released instead of timing out. */
    private var playbackRequestGeneration = 0L
    /** Set to [SystemClock.elapsedRealtime] when the viewer actually starts
     * playback (player shown, Resume on a parked Continue Watching cover, or
     * a replacement entering [UiState.PlaybackLoading]) so
     * [reportPlaybackBuffering] can hold its toast back while that session's
     * initial buffer is still normally filling. */
    private var activePlaybackSessionStartedAtMs = 0L
    /** Set when the viewer presses Resume on the [UiState.PreparingPlayback]
     * cover before negotiation has finished: the still-buffering session then
     * starts playing the instant it is ready instead of opening paused. */
    private var preparingResumeRequested = false
    private val openedAtMs = SystemClock.elapsedRealtime()
    private var restartingForFrozenPlayer = false
    /** Set by [holdPendingPlayback] for the negotiation in flight. */
    private var holdPlaybackRequested = false
    private val _playbackPending = MutableStateFlow(false)
    /** True while a stream or preview is being negotiated. No player exists
     * for it yet, and the screen may not show it either (the mini player's
     * next song), so the UI listens for HDMI removal on this (#692). */
    val playbackPending: StateFlow<Boolean> = _playbackPending.asStateFlow()
    /** The player removed while a replacement is negotiated. Retained so a
     * foreground-loss cleanup can release it and restore its previous screen. */
    private var pendingPlaybackReplacement: PendingPlaybackReplacement? = null
    /** Enhancement-only next-episode negotiation performed during the
     * Continue countdown. Separate from [playbackNegotiationJob] so a viewer
     * accepting the prompt can wait for and promote this exact reservation. */
    private var nextEpisodePreloadJob: Job? = null
    private var nextEpisodePreloadSessionId: String? = null
    private var continueAfterPreloadSessionId: String? = null
    private var nextTrackPreloadJob: Job? = null
    private var nextTrackPreloadSessionId: String? = null
    /** The servers' device lists this TV is on, one per server that approved
     * it. In-memory for the running session, same as [accessToken] — see
     * [AndroidConnectionStore]'s doc comment. */
    private var cachedSwarms: List<SwarmSummary> = emptyList()
    /** The servers [cachedSwarms] name. */
    private var rosterServers: List<RosterServer> = emptyList()
    /** Servers removed from this TV that a device list still names. */
    private var removedServers: Set<String> = emptySet()
    /** Set on a successful registration or a restored session; re-sent to [connectionStore] on every edit from the config page. */
    private var baseUrl: String? = null
    private var deviceName: String? = null
    /** This TV only has servers approved over the local network, so the SWARM service isn't involved. */
    private var localSession = false
    /** Servers without a SWARM entry that answered the last time this TV contacted them. */
    private var reachedLanServers: Set<String> = emptySet()
    /** Identifies the newest library load, so an older one that is still finishing doesn't overwrite it. */
    private var catalogLoadGeneration = 0
    /**
     * Settings is an overlay-like detour from the SWARM dashboard, but this
     * app models screens as state rather than with a navigation back stack.
     * Keep the exact dashboard we left so Back can restore it synchronously.
     * This is especially important for LAN-only sessions: they deliberately
     * have no rendezvous API client, so trying to rebuild the dashboard via
     * [loadRoster] leaves the user stranded in Settings.
     */
    private var settingsReturnDashboard: UiState.Dashboard? = null
    private var latestLanServers: List<LanServer> = emptyList()
    private data class LanRoute(val fingerprint: String, val address: String)
    private val activeLanRoutes = mutableMapOf<String, LanRoute>()
    private data class PendingClientError(val device: SwarmDevice, val report: ClientErrorReport)
    /** A catalog failure can make its own immediate report undeliverable.
     * Retain a small in-memory queue and retry after the next successful
     * catalog connection instead of silently losing the most useful error. */
    private val pendingClientErrors = mutableListOf<PendingClientError>()
    private val notificationServers = mutableMapOf<String, SwarmDevice>()
    private val playbackConnectionTracker = PlaybackConnectionTracker()

    /** What came of asking the SWARM service for this TV's servers. */
    private class RosterAnswer(
        val serviceUnreachable: Boolean,
        /** The library on screen came from a server that is gone, so another screen has already replaced it. */
        val leftLibrary: Boolean,
    )

    /** The server list as last written to [connectionStore]. */
    private var savedServers: List<RosterServer> = emptyList()
    /** Connecting behind a saved library that is already on screen. */
    private var startupJob: Job? = null
    /** Done once a title picked from that saved library can expect to reach its server. */
    private var startupConnection: Job? = null
    /** Brings the library on screen up to date without replacing the screen. */
    private var libraryRefreshJob: Job? = null

    private val proxy = PeerLoopbackProxy.start()
    private val catalogSession = CatalogSession(proxy, catalogCache) { serverId ->
        reportServerReconnected(serverId)
    }

    init {
        lanDiscovery.start()
        resumeAfterRestart?.let { viewModelScope.launch { resumeWhenLibraryOpens(it) } }
        val watchHistory = viewModelScope.launch {
            val loaded = watchStateStore.all()
            lastWatchStateUpdatedAt = maxOf(
                lastWatchStateUpdatedAt,
                loaded.values.maxOfOrNull { it.updatedAt } ?: 0L,
            )
            // A very fast restored session can report progress while the IO
            // snapshot is loading. Merge newest-per-fingerprint instead of
            // letting that older snapshot overwrite the live save.
            _watchStates.value = (loaded.keys + _watchStates.value.keys).associateWith { fingerprint ->
                listOfNotNull(loaded[fingerprint], _watchStates.value[fingerprint])
                    .maxBy { it.updatedAt }
            }
        }
        val watchlist = viewModelScope.launch { _watchlistKeys.value = watchlistStore.loadAll() }
        // Load parental rules before restoring a session. Previously these
        // launched concurrently, so a fast catalog-cache read could paint an
        // unrestricted library before Room emitted the enabled Family Mode
        // row; merely updating the settings flow afterward never re-filtered
        // those already-visible entries.
        viewModelScope.launch {
            applyKidModeRules()
            _disconnectedServerFingerprints.value = disconnectedServerStore.loadDisconnected()
            removedServers = disconnectedServerStore.loadRemoved()
            if (testingModeAvailable && initialTestingToken != null) {
                _state.value = connectionSetupDashboard()
                enableTestingModeInternal(initialTestingToken)
            } else {
                restoreSession(listOf(watchHistory, watchlist))
            }
        }
        viewModelScope.launch {
            lanDiscovery.servers.collect { discovered ->
                val known = latestLanServers.mapTo(hashSetOf()) { normalizeFingerprint(it.certFingerprint) }
                latestLanServers = discovered
                val discoveredFingerprints = discovered.mapTo(mutableSetOf()) { normalizeFingerprint(it.certFingerprint) }
                activeLanRoutes.entries.removeAll { (_, route) -> route.fingerprint !in discoveredFingerprints }
                val moved = adoptDiscoveredLanRoutes()
                // A server that just announced a new address is worth trying at once.
                if (localSession) reachedLanServers = reachedLanServers + moved
                refreshDashboardDevices()
                // A server the library is missing may just have come back, or moved.
                // Discovery says so once, whichever page the viewer is on.
                val returned = (discoveredFingerprints - known) + moved
                if (openCatalogState() != null && returned.any { it in _unreachableServerFingerprints.value }) {
                    refreshLibraryInPlace()
                }
                maybeStartTestingPairing()
            }
        }
        viewModelScope.launch {
            loadPairedLanServers()
            refreshDashboardDevices()
        }
        viewModelScope.launch { _likedFingerprints.value = likedEntriesStore.loadAll() }
        viewModelScope.launch {
            clientNotificationStore.observe().collect { _resolvedProblemNotifications.value = it }
        }
        // Keep the UI tied to Room's authoritative row instead of taking a
        // one-time startup snapshot. Enabling/updating Kid Mode is async;
        // observing the row guarantees the enabled state survives settings
        // navigation and application restarts as soon as the transaction
        // commits.
        viewModelScope.launch {
            kidModeStore.observe().collect { applyKidModeRules() }
        }
        // Presence is live state, not a manual maintenance action. Refresh
        // it only while the dashboard is visible so server online/offline
        // badges stay current without disrupting browsing or playback.
        viewModelScope.launch {
            while (true) {
                delay(DASHBOARD_PRESENCE_REFRESH_MS)
                refreshDashboardPresence()
            }
        }
    }

    /**
     * Cold-start session resume, run once from [init] while [UiState.Loading]
     * is showing. A library saved on this TV is shown first, and the servers
     * are connected to behind it. Without one, a complete SWARM session is
     * tried first, then the servers approved over the local network. If
     * neither exists, the normal dashboard opens in connection-setup mode so
     * first-run and returning users share one UI.
     */
    private suspend fun restoreSession(history: List<Job>) {
        val token = tokenStore.load()
        val saved = token?.let { connectionStore.get() }
        if (token != null && saved != null && saved.swarms.isNotEmpty()) {
            localSession = false
            accessToken = token
            deviceId = saved.deviceId
            baseUrl = saved.baseUrl
            deviceName = saved.deviceName
            cachedSwarms = saved.swarms
            client = StunApiClient(saved.baseUrl)
            loadPairedLanServers()
            savedServers = connectionStore.servers()
            val joined = saved.swarms.mapTo(hashSetOf()) { it.id }
            rosterServers = savedServers.filter { server ->
                server.fingerprint !in removedServers && server.swarmIds.any { it in joined }
            }
            if (showSavedLibrary(history)) {
                connectSavedSwarmSession(saved, token)
                return
            }
            rosterServers = emptyList()
            val effectiveBaseUrl = resolveSavedBaseUrl(saved, token)
            baseUrl = effectiveBaseUrl
            client = StunApiClient(effectiveBaseUrl)
            establishSignaling(effectiveBaseUrl, token, saved.deviceId)
            loadRoster(openBrowseWhenConnected = true)
            return
        }

        val local = lanConnectionStore.mostRecent()
        if (local != null) {
            loadPairedLanServers()
            localSession = true
            deviceId = deviceId ?: "lan-client-${certFingerprint.take(16)}"
            deviceName = local.deviceName
            // Discovery and Room restore run concurrently. If mDNS won that
            // race, use its current route immediately instead of restoring a
            // stale DHCP address and waiting for another discovery emission
            // that may never arrive. Trust remains anchored to the exact same
            // certificate fingerprint, so no new pairing is needed.
            adoptDiscoveredLanRoutes()
            if (showSavedLibrary(history)) {
                refreshLibraryInPlace()
                startupConnection = libraryRefreshJob
                return
            }
            val reachable = anyLanServerReachable()
            val dashboard = UiState.Dashboard(dashboardDevices(emptyList()))
            if (reachable) openCatalog(dashboard) else _state.value = dashboard
            return
        }
        _state.value = connectionSetupDashboard()
    }

    /** Every server this TV uses, as far as it knows right now. */
    private fun knownDevices(): List<SwarmDevice> = dashboardDevices(rosterServers.map { it.device })

    /** Puts the library stored on this TV on screen, using no network. False if there is none. */
    private suspend fun showSavedLibrary(history: List<Job>): Boolean {
        val dashboard = knownDevices()
        val devices = effectiveCatalogDevices(dashboard)
        val entries = withContext(Dispatchers.IO) {
            catalogSession.cachedEntries(devices, clientCertificate, clientKey)
        }
        if (entries.isEmpty()) return false
        // Continue Watching and Watchlist are saved here too; waiting for them
        // keeps their rows from appearing above the viewer a moment later.
        history.joinAll()
        // Filtered again if the rules change while this is away from the main thread.
        var restriction: KidModeSettings?
        var allowed: List<MergedEntry>
        do {
            restriction = _kidModeSettings.value
            allowed = withContext(Dispatchers.Default) { applyKidMode(entries, restriction) }
        } while (restriction != _kidModeSettings.value)
        _state.value = UiState.Catalog(
            devices = devices,
            dashboardDevices = dashboard,
            entries = allowed,
            loading = false,
            restriction = restriction,
        )
        // Not awaited: a title can be picked as soon as the library is up, so
        // the caller must start connecting without giving up the main thread.
        viewModelScope.launch { publishCatalogUpdate(entries) }
        return true
    }

    /**
     * Connects to the SWARM service behind a saved library. Servers at home
     * are asked directly meanwhile, so they don't wait for the service.
     */
    private fun connectSavedSwarmSession(saved: SavedConnection, token: String) {
        suspend fun askService(): RosterAnswer? = coroutineScope {
            val url = resolveSavedBaseUrl(saved, token)
            if (baseUrl == saved.baseUrl) {
                baseUrl = url
                client = StunApiClient(url)
            }
            if (signaling == null) launch { establishSignaling(url, token, saved.deviceId) }
            fetchRosters()
        }
        val service = viewModelScope.async { askService() }
        startupConnection = service
        startupJob = viewModelScope.launch {
            val generation = catalogLoadGeneration
            val direct = launch {
                try {
                    val devices = effectiveCatalogDevices(knownDevices())
                    val result = withContext(Dispatchers.IO) {
                        catalogSession.refresh(devices, clientCertificate, clientKey) { soFar ->
                            withContext(Dispatchers.Main) { showCatalogEntries(generation, soFar.entries) }
                        }
                    }
                    showCatalogEntries(generation, result.entries)
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    Log.w(logTag, "could not reach the saved servers directly", error)
                }
            }
            var answer = service.await()
            direct.cancel()
            applyStartupRoster(answer)
            // The dashboard asks again by itself. A library left on screen has to as well,
            // while the service hasn't answered or a server is out of reach: one switched on
            // later is only listed with its address then.
            while (answer != null) {
                delay(DASHBOARD_PRESENCE_REFRESH_MS)
                val missing = _unreachableServerFingerprints.value
                val hadAnswered = !answer.serviceUnreachable
                if (_state.value is UiState.Dashboard || (hadAnswered && missing.isEmpty())) continue
                if (accessToken != token) break // signed in afresh meanwhile
                fun routesToMissing() = rosterServers.filter { it.fingerprint in missing }
                    .map { it.device.online to it.device.metadata }
                val before = rosterServers
                val routesBefore = routesToMissing()
                answer = askService() ?: break
                val news = if (hadAnswered) {
                    routesToMissing() != routesBefore
                } else {
                    !answer.serviceUnreachable || rosterServers != before
                }
                if (news) applyStartupRoster(answer)
            }
        }
    }

    /** The service has answered, or failed to, behind a saved library. */
    private fun applyStartupRoster(answer: RosterAnswer?) {
        if (_testingMode.value != null || answer?.leftLibrary == true) return
        val current = _state.value
        if (current is UiState.Dashboard) {
            // Set directly: a viewer who came here is not sent back to the library.
            if (!current.connectionSetup) {
                _state.value = current.copy(
                    devices = knownDevices(),
                    serviceUnreachable = answer?.serviceUnreachable == true,
                )
            }
            return
        }
        if (openCatalogState() != null) refreshLibraryInPlace()
    }

    /**
     * This TV was taken off a server, or its demo ended: that library goes,
     * wherever a copy is held. The one on screen is replaced; the ones minimized
     * music, a stream still starting or Settings would lead back to no longer
     * do. Returns whether the one on screen went.
     */
    private fun dropRemovedLibraries(serviceUnreachable: Boolean): Boolean {
        val dashboard = knownDevices()
        fun UiState.Dashboard.upToDate() = if (connectionSetup) this else copy(devices = dashboard)
        settingsReturnDashboard = settingsReturnDashboard?.upToDate()

        val open = openCatalogState()
        val music = _minimizedPlayer.value
        val musicLibrary = music?.previous?.embeddedCatalog()
        val starting = pendingPlaybackReplacement?.player
        val known = dashboard.mapTo(hashSetOf()) { normalizeFingerprint(it.certFingerprint) }
        fun UiState.Catalog.removed() = devices.filter { normalizeFingerprint(it.certFingerprint) !in known }
        val removed = listOfNotNull(open, musicLibrary, starting?.previous?.embeddedCatalog())
            .flatMapTo(hashSetOf()) { library -> library.removed().map { it.deviceId } }
        if (removed.isEmpty()) return false

        val leavesLibrary = open != null && open.removed().isNotEmpty()
        if (leavesLibrary || starting != null || music == null || musicLibrary == null || music.serverId in removed) {
            stopAllStreaming()
        } else {
            // Another server is playing it, so it goes on, with only what is left behind it.
            val remaining = musicLibrary.copy(
                devices = musicLibrary.devices.filterNot { it.deviceId in removed },
                dashboardDevices = dashboard,
                entries = musicLibrary.entries.mapNotNull { entry ->
                    (entry.sources - removed).takeIf { it.isNotEmpty() }?.let { entry.copy(sources = it) }
                },
            )
            _minimizedPlayer.value = replaceEmbeddedCatalog(music, remaining) as UiState.Player
            recomputeActiveTrackSuccessor()
        }
        removed.forEach(catalogSession::disconnect)
        if (!leavesLibrary) return false

        catalogUpdatesJob?.cancel()
        catalogLoadGeneration += 1
        val remaining = UiState.Dashboard(dashboard, serviceUnreachable = serviceUnreachable)
        if (dashboard.any(::isConnectedMediaServer)) openCatalog(remaining) else _state.value = remaining
        return true
    }

    /** Fetches live data for the library on screen. Focus, scrolling and the
     * screen stay as they are, and a server that doesn't answer is named. */
    private fun refreshLibraryInPlace() {
        libraryRefreshJob?.cancel()
        libraryRefreshJob = viewModelScope.launch {
            if (openCatalogState() == null) return@launch
            catalogUpdatesJob?.cancel()
            catalogLoadGeneration += 1
            val generation = catalogLoadGeneration
            fun current() = effectiveCatalogDevices(knownDevices())
            var devices = current()
            updateOpenCatalog { it.copy(devices = devices, dashboardDevices = knownDevices()) }
            loadLiveCatalog(devices, generation)
            // mDNS may have found a new address while the old one was being tried.
            val latest = current()
            val moved = latest.map { it.metadata["peer_addr"] } != devices.map { it.metadata["peer_addr"] }
            if (moved && _unreachableServerFingerprints.value.isNotEmpty() && generation == catalogLoadGeneration) {
                devices = latest
                updateOpenCatalog { it.copy(devices = devices) }
                loadLiveCatalog(devices, generation)
            }
            if (generation != catalogLoadGeneration) return@launch
            // A viewer now on the dashboard stays there.
            (_state.value as? UiState.Dashboard)?.takeUnless { it.connectionSetup }?.let {
                _state.value = it.copy(devices = dashboardDevices(it.devices))
            }
            if (openCatalogState() != null) startCatalogChangeFeed(devices)
        }
    }

    /**
     * A packaged/configured endpoint may legitimately replace a saved one
     * after DNS or DHCP changes. Adopt it only when the existing bearer token
     * still works there; otherwise retain the saved endpoint so a build
     * accidentally pointed at another service cannot strand a valid session
     * or send it into a re-registration loop.
     */
    private suspend fun resolveSavedBaseUrl(saved: SavedConnection, token: String): String {
        val savedUrl = saved.baseUrl.trim().trimEnd('/')
        val configuredUrl = rendezvousUrl.trim().trimEnd('/')
        if (configuredUrl.isEmpty() || configuredUrl == savedUrl) return savedUrl
        val configured = StunApiClient(configuredUrl)
        for (swarm in saved.swarms) {
            try {
                configured.swarmDevices(token, swarm.id)
                connectionStore.updateBaseUrl(configuredUrl)
                Log.i(logTag, "migrated saved SWARM endpoint to the configured service")
                return configuredUrl
            } catch (error: StunClientError) {
                // One server having removed this TV says nothing about the rest.
                if (error.removedThisTv) continue
                Log.w(logTag, "configured SWARM endpoint did not accept the saved session; keeping its saved address", error)
                break
            }
        }
        return savedUrl
    }

    /** The service answered, and this TV isn't on that server's list any more. */
    private val StunClientError.removedThisTv: Boolean
        get() = this is StunClientError.Api && status == 403 && code == "forbidden"

    private fun registrationAs(name: String) = DeviceRegistration(
        name = name,
        deviceType = DeviceType.CLIENT,
        machineId = machineId,
        certFingerprint = certFingerprint,
        platform = "android-tv",
        appVersion = "0.1.0",
    )

    /** A sign-in only means something to the service that gave it. */
    private suspend fun serviceSignIn(): String? =
        accessToken?.takeIf { baseUrl?.trim()?.trimEnd('/') == activationServiceUrl() }

    /** The name the next server sees this TV as. */
    private var codeDeviceName = "Fire TV"
    private val serverCodes = ServerCodes(
        pairing = lanDiscovery,
        registration = { registrationAs(codeDeviceName) },
        nearby = lanDiscovery.servers.map { found ->
            val mine = _pairedLanFingerprints.value + rosterServers.map { it.fingerprint }
            found.filterNot { normalizeFingerprint(it.certFingerprint) in mine }
        },
        service = { activationServiceUrl().takeIf { it.isNotEmpty() }?.let { StunApiClient(it) } },
        accessToken = ::serviceSignIn,
    )
    val serverCode: StateFlow<ServerCode> = serverCodes.current

    /** Servers approved over the local network become usable away from it. */
    private val awayAccess = AwayAccess(object : AwayAccessHost {
        override val service: ServerListService?
            get() = activationServiceUrl().takeIf { it.isNotEmpty() }?.let { url ->
                val api = StunApiClient(url)
                object : ServerListService, CodeService by api {
                    override suspend fun serversOf(accessToken: String, swarmId: String) =
                        api.swarmDevices(accessToken, swarmId).devices
                    override suspend fun leave(accessToken: String, swarmId: String, deviceId: String) =
                        api.leaveSwarm(accessToken, swarmId, deviceId)
                }
            }

        override fun registration() = registrationAs(deviceName ?: "Fire TV")
        override suspend fun accessToken() = serviceSignIn()
        override fun joinedLists() = cachedSwarms.mapTo(hashSetOf()) { it.id }

        override fun homeOnlyServers(): List<SwarmDevice> {
            if (_testingMode.value != null) return emptyList()
            return knownDevices().filter { device ->
                device.metadata["lan_only"] == "true" && !isDisconnected(device) &&
                    normalizeFingerprint(device.certFingerprint) in reachedLanServers
            }
        }

        override fun isHomeServer(fingerprint: String) =
            _testingMode.value == null && fingerprint in _pairedLanFingerprints.value

        override fun isQuiet(): Boolean {
            val screen = _state.value
            // Buzz talks to one server, by the id it had when it was opened.
            val settled = screen is UiState.Dashboard || screen is UiState.Settings ||
                (screen.embeddedCatalog() != null && screen !is UiState.Buzz)
            return settled && _minimizedPlayer.value == null && pendingPlaybackReplacement == null &&
                !_playbackPending.value && _browsePreview.value == null
        }

        override suspend fun ask(server: SwarmDevice, path: String) = withContext(Dispatchers.IO) {
            catalogSession.ask(server, path, clientCertificate, clientKey)
        }

        override suspend fun preload(server: SwarmDevice) {
            withTimeoutOrNull(CATALOG_LOAD_TIMEOUT_MS) {
                withContext(Dispatchers.IO) {
                    catalogSession.refresh(listOf(withPreferredLanRoute(server)), clientCertificate, clientKey)
                }
            }
        }

        override suspend fun adopt(approval: ServerApproval.ThroughService, server: SwarmDevice) =
            adoptAwayAccess(approval, server)
    })

    init {
        viewModelScope.launch { awayAccess.keepUpgrading() }
    }

    /** The SWARM service now lists a server this TV used at home. Whatever is
     * on screen stays; only the way the server is reached changes. */
    private suspend fun adoptAwayAccess(approval: ServerApproval.ThroughService, server: SwarmDevice) {
        val url = activationServiceUrl()
        val fingerprint = normalizeFingerprint(server.certFingerprint)
        val homeIds = serverDeviceIds(fingerprint) - server.deviceId
        saveApprovedMembership(
            StunApiClient(url), url, deviceName ?: "Fire TV",
            RegisterDeviceResponse(approval.accessToken, approval.deviceId, approval.swarm),
            reuseToken = approval.keepsOthers,
        )
        rosterServers = rosterServers.filterNot { it.fingerprint == fingerprint } +
            RosterServer(server, setOf(approval.swarm.id))
        if (fingerprint in removedServers) {
            removedServers = removedServers - fingerprint
            disconnectedServerStore.setRemoved(fingerprint, false)
        }
        persistServers()
        val devices = knownDevices()
        if (openCatalogState() != null) {
            // Titles name the server they came from, so they change with the list.
            catalogUpdatesJob?.cancel()
            catalogLoadGeneration += 1
            val generation = catalogLoadGeneration
            val usable = devices.filterNot(::isDisconnected)
            val entries = withContext(Dispatchers.IO) {
                catalogSession.cachedEntries(usable, clientCertificate, clientKey)
            }
            if (entries.isNotEmpty()) showCatalogEntries(generation, entries)
            refreshLibraryInPlace()
        } else {
            (_state.value as? UiState.Dashboard)?.takeUnless { it.connectionSetup }?.let { _state.value = it.copy(devices = devices) }
        }
        settingsReturnDashboard = settingsReturnDashboard?.let { if (it.connectionSetup) it else it.copy(devices = devices) }
        homeIds.forEach { catalogSession.forget(it) }
        establishSignaling(url, approval.accessToken, approval.deviceId)
    }

    /** Shows a code until a server takes it, then connects to that server.
     * Runs for as long as the code can be seen. This TV's sign-in stays in
     * memory and is saved only once the server has approved it. */
    suspend fun showServerCode(deviceName: String) {
        if (_testingMode.value != null) return
        codeDeviceName = deviceName.ifBlank { "Fire TV" }
        serverCodes.showUntilApproved { approval ->
            // Goes on by itself if the viewer leaves the screen now.
            viewModelScope.launch { onServerApproval(approval, codeDeviceName) }.join()
        }
    }

    private suspend fun onServerApproval(approval: ServerApproval, name: String) {
        when (approval) {
            is ServerApproval.AtHome -> onHomeServerApproval(approval.server, name)
            is ServerApproval.ThroughService -> {
                val url = activationServiceUrl()
                val api = StunApiClient(url)
                saveApprovedMembership(
                    api, url, name,
                    RegisterDeviceResponse(approval.accessToken, approval.deviceId, approval.swarm),
                    reuseToken = approval.keepsOthers,
                )
                establishSignaling(url, approval.accessToken, approval.deviceId)
                restoreRemovedServers(api, approval.accessToken, approval.swarm.id)
                notify("${approval.swarm.name} was added.", ClientNotificationKind.SUCCESS)
                loadRoster(openBrowseWhenConnected = true)
            }
        }
    }

    /** Where codes and the demo come from. The servers already in use may be
     * listed on another service, which then takes new ones as well. */
    private fun activationServiceUrl(): String =
        baseUrl?.takeIf { cachedSwarms.isNotEmpty() }?.trim()?.trimEnd('/')?.takeIf { it.isNotEmpty() }
            ?: rendezvousUrl.trim().trimEnd('/')

    private suspend fun saveApprovedMembership(
        api: StunApiClient,
        url: String,
        name: String,
        membership: RegisterDeviceResponse,
        reuseToken: Boolean,
    ) {
        val swarms = if (reuseToken) {
            (cachedSwarms + membership.swarm).distinctBy { it.id }
        } else {
            listOf(membership.swarm)
        }
        if (reuseToken) {
            connectionStore.updateSwarms(swarms)
        } else {
            tokenStore.save(membership.accessToken)
            connectionStore.saveNewConnection(url, name, membership.deviceId, membership.swarm)
            savedServers = emptyList()
        }
        cachedSwarms = swarms
        client = api
        accessToken = membership.accessToken
        deviceId = membership.deviceId
        baseUrl = url
        deviceName = name
        localSession = false
    }

    /**
     * Runs while the setup dashboard is in front: asks whether the demo is up,
     * soon again at first and then less often, until it is, or this screen no
     * longer needs to know. A TV still joining Wi-Fi or one slow reply must not
     * hide the button for good. The screen's other actions work meanwhile.
     */
    suspend fun watchDemoAvailability() {
        var wait = DEMO_RETRY_FIRST_MS
        while (true) {
            val dashboard = _state.value as? UiState.Dashboard ?: return
            if (!dashboard.connectionSetup || dashboard.demoAvailable || cachedSwarms.isNotEmpty()) return
            checkDemoAvailability()
            delay(wait)
            wait = (wait * 2).coerceAtMost(DEMO_RETRY_MAX_MS)
        }
    }

    /** One look at whether the demo server can be offered. */
    private suspend fun checkDemoAvailability() {
        val dashboard = _state.value as? UiState.Dashboard ?: return
        if (!dashboard.connectionSetup || _testingMode.value != null || cachedSwarms.isNotEmpty()) return
        val url = activationServiceUrl()
        val available = try {
            url.isNotEmpty() && StunApiClient.forDemo(url).demoAvailability().available
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            false
        }
        val current = _state.value as? UiState.Dashboard ?: return
        if (current.connectionSetup && _testingMode.value == null && activationServiceUrl() == url) {
            _state.value = current.copy(demoAvailable = available)
        }
    }

    fun startDemo(name: String, appVersion: String) {
        val dashboard = _state.value as? UiState.Dashboard ?: return
        if (!dashboard.connectionSetup || !dashboard.demoAvailable || cachedSwarms.isNotEmpty() ||
            _testingMode.value != null || lanPairingJob?.isActive == true
        ) return
        val url = activationServiceUrl()
        val clientName = name.ifBlank { "Fire TV" }
        val connecting = UiState.ConnectingDemo(dashboard.copy(demoAvailable = false))
        _state.value = connecting
        demoJob = viewModelScope.launch {
            var peer: SwarmDevice? = null
            var saved = false
            val previousSignaling = signaling
            try {
                val api = StunApiClient.forDemo(url)
                val joined = api.joinDemo(
                    DeviceRegistration(
                        name = clientName,
                        deviceType = DeviceType.CLIENT,
                        machineId = machineId,
                        certFingerprint = certFingerprint,
                        platform = "firetv-api25",
                        appVersion = appVersion,
                    ),
                )
                val signalJob = launch { establishSignaling(url, joined.accessToken, joined.deviceId) }
                try {
                    var peerAdvertised = false
                    val connected = awaitDemoConnection {
                        val roster = try {
                            api.swarmDevices(joined.accessToken, joined.swarm.id)
                        } catch (_: StunClientError) {
                            return@awaitDemoConnection null
                        }
                        val server = selectDemoServer(roster.devices, joined.deviceId)
                            ?.copy(name = DEMO_SERVER_NAME, online = true)
                            ?: return@awaitDemoConnection null
                        peerAdvertised = true
                        if (server.deviceId != peer?.deviceId) peer?.let { catalogSession.disconnect(it.deviceId) }
                        peer = server
                        val result = catalogSession.refresh(listOf(server), clientCertificate, clientKey)
                        result.takeIf { it.unreachable.isEmpty() }?.let { server to it.entries }
                    }
                    if (connected == null) {
                        _state.value = connecting.copy(
                            error = if (peerAdvertised) DEMO_CONNECTION_FAILED else DEMO_UNAVAILABLE,
                        )
                        return@launch
                    }
                    val (server, entries) = connected
                    withContext(NonCancellable) {
                        markConnected(normalizeFingerprint(server.certFingerprint))
                        val membership = joined.copy(swarm = joined.swarm.copy(name = DEMO_SERVER_NAME))
                        saveApprovedMembership(StunApiClient(url), url, clientName, membership, reuseToken = false)
                        rosterServers = listOf(RosterServer(server, setOf(membership.swarm.id)))
                        persistServers()
                        saved = true
                        openCatalog(UiState.Dashboard(dashboardDevices(listOf(server))), entries)
                    }
                } finally {
                    signalJob.cancel()
                }
            } catch (error: CancellationException) {
                if (_state.value == connecting) _state.value = connecting.previous
                throw error
            } catch (error: StunClientError) {
                _state.value = connecting.copy(error = demoJoinError(error))
            } catch (_: Exception) {
                _state.value = connecting.copy(error = DEMO_UNAVAILABLE)
            } finally {
                if (!saved) {
                    peer?.let { catalogSession.disconnect(it.deviceId) }
                    if (signaling !== previousSignaling) {
                        signaling?.close()
                        signaling = null
                        catalogSession.punchFallback = null
                    }
                }
            }
        }
    }

    fun backFromDemo() {
        val current = _state.value as? UiState.ConnectingDemo ?: return
        if (current.error == null) {
            demoJob?.cancel()
        } else {
            _state.value = current.previous
        }
    }

    /**
     * Connects directly to a discovered server. This succeeds without a
     * code when the server already trusts this client's certificate; a new
     * client is rejected by the existing mutual-TLS verifier and can then
     * use [startLanPairing] once to display a media-server approval code.
     *
     * [server] may already be a trusted, previously-paired device (the
     * common case: the user is just reselecting a server they stream from
     * all the time). Captured *before* the connection attempt — not
     * re-derived inside [connectLanServerNow] — because a successful pairing
     * updates [_pairedLanFingerprints] before that function's catalog fetch
     * even runs (see [startLanPairing]), which would otherwise make every
     * caller look "already trusted" by the time it could check.
     */
    fun enableTestingMode() {
        if (!testingModeAvailable) return
        viewModelScope.launch { enableTestingModeInternal(testingToken = null) }
    }

    fun enableTestingModeForAutomation(token: String) {
        if (!testingModeAvailable || token.length < 32) return
        viewModelScope.launch { enableTestingModeInternal(testingToken = token) }
    }

    private suspend fun enableTestingModeInternal(testingToken: String?) {
        val identityProvider = testingIdentityProvider ?: return
        if (_testingMode.value != null) return
        val identity = withContext(Dispatchers.IO) {
            clearTestingIdentity()
            identityProvider()
        }
        startupJob?.cancel()
        startupConnection?.cancel()
        libraryRefreshJob?.cancel()
        settingsReturnDashboard?.devices?.forEach { catalogSession.disconnect(it.deviceId) }
        approvedLanServers().forEach { catalogSession.disconnect(it.asSwarmDevice().deviceId) }
        activeIdentity = identity
        this.testingToken = testingToken
        testingAttemptedFingerprints.clear()
        testingActivation = null
        localSession = false
        settingsReturnDashboard = null
        _state.value = connectionSetupDashboard()

        val expiresAt = SystemClock.elapsedRealtime() + TESTING_MODE_DURATION_MS
        _testingMode.value = TestingModeStatus(TESTING_MODE_DURATION_MS / 1_000)
        Log.w(logTag, "TV_E2E_TEST_MODE enabled expires_in=600 pairing_code=$TESTING_PAIRING_CODE")
        notify("Testing mode enabled for 10 minutes.", ClientNotificationKind.WARNING)
        testingModeTimerJob?.cancel()
        testingModeTimerJob = viewModelScope.launch {
            while (true) {
                val remainingMs = expiresAt - SystemClock.elapsedRealtime()
                if (remainingMs <= 0) break
                _testingMode.value = TestingModeStatus((remainingMs + 999) / 1_000)
                delay(1_000)
            }
            testingModeTimerJob = null
            disableTestingModeInternal()
        }
        maybeStartTestingPairing()
    }

    fun disableTestingMode() {
        viewModelScope.launch { disableTestingModeInternal() }
    }

    private suspend fun disableTestingModeInternal() {
        if (_testingMode.value == null && activeIdentity == primaryIdentity) return
        testingModeTimerJob?.cancel()
        testingModeTimerJob = null
        testingPairingJob?.cancel()
        testingPairingJob = null
        lanPairingJob?.cancel()
        lanPairingJob = null
        val activeTesting = testingActivation
        testingActivation = null
        if (activeTesting != null) {
            val (server, activation) = activeTesting
            lanDiscovery.endTestingPairing(server, activation)
                .onFailure { Log.w(logTag, "could not explicitly revoke testing activation; server TTL remains the fallback", it) }
            val deviceId = server.asSwarmDevice().deviceId
            catalogSession.disconnect(deviceId)
            catalogCache.remove(deviceId)
            reachedLanServers = reachedLanServers - normalizeFingerprint(server.certFingerprint)
            _pairedLanFingerprints.value = _pairedLanFingerprints.value - normalizeFingerprint(server.certFingerprint)
            _pairedLanServers.value = _pairedLanServers.value.filterNot {
                normalizeFingerprint(it.certFingerprint) == normalizeFingerprint(server.certFingerprint)
            }
        }
        _lanPairingActivation.value = null
        _lanPairingBusy.value = false
        _lanError.value = null
        localSession = false
        activeIdentity = primaryIdentity
        testingToken = null
        testingAttemptedFingerprints.clear()
        withContext(Dispatchers.IO) { clearTestingIdentity() }
        _testingMode.value = null
        _state.value = connectionSetupDashboard()
        Log.w(logTag, "TV_E2E_TEST_MODE disabled ephemeral_connection_removed=true")
        notify("Testing mode disabled; its server connection was removed.", ClientNotificationKind.SUCCESS)
    }

    private fun maybeStartTestingPairing() {
        if (_testingMode.value == null || testingActivation != null || testingPairingJob?.isActive == true) return
        val candidates = latestLanServers.filter {
            normalizeFingerprint(it.certFingerprint) !in testingAttemptedFingerprints
        }
        if (candidates.isEmpty()) return
        testingPairingJob = viewModelScope.launch {
            try {
                for (server in candidates) {
                    if (_testingMode.value == null) return@launch
                    val fingerprint = normalizeFingerprint(server.certFingerprint)
                    testingAttemptedFingerprints += fingerprint
                    _lanPairingBusy.value = true
                    _lanError.value = null
                    val started = lanDiscovery.beginTestingPairing(
                        server = server,
                        deviceName = deviceName ?: "Fire TV testing",
                        fingerprint = certFingerprint,
                        testingToken = testingToken,
                    )
                    if (started.isFailure) {
                        Log.i(logTag, "testing pairing rejected by ${server.name}; trying the next discovered server")
                        continue
                    }
                    val activation = started.getOrThrow()
                    _lanPairingActivation.value = activation
                    var status = activation.status
                    while (status == "pending" && _testingMode.value != null) {
                        delay(1_000)
                        status = lanDiscovery.pollPairing(server, activation).getOrElse {
                            Log.w(logTag, "testing pairing poll failed for ${server.name}", it)
                            "failed"
                        }
                    }
                    if (status != "approved") continue
                    testingActivation = server to activation
                    rememberPairedLanServer(server)
                    catalogCache.markTestingServer(server.asSwarmDevice().deviceId)
                    Log.w(
                        logTag,
                        "TV_E2E_TEST_PAIRING approved server=${server.name} fingerprint=${server.certFingerprint}",
                    )
                    var connected = false
                    while (!connected && _testingMode.value != null) {
                        connected = connectLanServerNow(
                            server = server,
                            clientName = deviceName ?: "Fire TV testing",
                            knownPaired = true,
                            persistConnection = false,
                        )
                        if (!connected && _testingMode.value != null) {
                            Log.w(logTag, "testing-mode catalog connection failed; retrying ${server.name}")
                            delay(1_000)
                        }
                    }
                    return@launch
                }
                _lanPairingBusy.value = false
                val message = "No discovered media server accepted debug testing mode."
                _lanError.value = message
                notify(message, ClientNotificationKind.ERROR)
            } finally {
                testingPairingJob = null
            }
        }
    }

    fun connectLanServer(server: LanServer, deviceName: String) {
        if (_testingMode.value != null) {
            maybeStartTestingPairing()
            return
        }
        val knownPaired = normalizeFingerprint(server.certFingerprint) in _pairedLanFingerprints.value
        viewModelScope.launch { connectLanServerNow(server, deviceName, knownPaired, userInitiated = true) }
    }

    /**
     * Manual-entry fallback for when mDNS announcements can't be seen on the
     * LAN (proven real: a full-tunnel VPN swallowing 224.0.0.251 left the
     * server list empty with no error anywhere). Asks the pairing port at
     * the typed address for the same identity discovery would have carried,
     * then hands the result to the normal pairing overlay via
     * [manualLanServer]. The port defaults to the server's default; the
     * `info` reply reports the authoritative ports.
     */
    fun fetchManualLanServer(hostInput: String) {
        val parsed = parseManualServerInput(hostInput)
        if (parsed == null) {
            val message = "Enter the server's IP address, optionally with :port (for example 192.168.0.126)."
            _lanError.value = message
            notify(message, ClientNotificationKind.ERROR)
            return
        }
        val (host, port) = parsed
        lanPairingJob?.cancel()
        lanPairingJob = viewModelScope.launch {
            _lanPairingBusy.value = true
            _lanError.value = null
            _manualLanServer.value = null
            val server = lanDiscovery.fetchServerInfo(host, port)
            _lanPairingBusy.value = false
            if (server.isFailure) {
                val message = server.exceptionOrNull()?.message ?: "Could not reach that address."
                _lanError.value = message
                notify(message, ClientNotificationKind.ERROR)
                return@launch
            }
            _manualLanServer.value = server.getOrThrow()
        }
    }

    fun clearManualLanServer() {
        _manualLanServer.value = null
    }

    fun startLanPairing(server: LanServer, deviceName: String) {
        if (_testingMode.value != null) {
            maybeStartTestingPairing()
            return
        }
        val trimmedName = deviceName.ifBlank { "Fire TV" }
        lanPairingJob?.cancel()
        lanPairingJob = viewModelScope.launch {
            _lanPairingBusy.value = true
            _lanPairingActivation.value = null
            _lanError.value = null
            val started = lanDiscovery.beginPairing(server, trimmedName, certFingerprint)
            if (started.isFailure) {
                _lanPairingBusy.value = false
                val message = started.exceptionOrNull()?.message ?: "Could not request a LAN activation code."
                _lanError.value = message
                notify(message, ClientNotificationKind.ERROR)
                return@launch
            }
            val activation = started.getOrThrow()
            _lanPairingActivation.value = activation
            var consecutivePollFailures = 0
            while (true) {
                delay(2_000)
                val polled = lanDiscovery.pollPairing(server, activation)
                if (polled.isFailure) {
                    consecutivePollFailures += 1
                    if (consecutivePollFailures < 3) continue
                    _lanPairingBusy.value = false
                    val message = polled.exceptionOrNull()?.message ?: "Could not check the LAN approval."
                    _lanError.value = message
                    notify(message, ClientNotificationKind.ERROR)
                    return@launch
                }
                consecutivePollFailures = 0
                when (polled.getOrThrow()) {
                    "pending" -> Unit
                    "expired" -> {
                        _lanPairingBusy.value = false
                        val message = "This LAN activation code expired. Select Try again for a new code."
                        _lanError.value = message
                        notify(message, ClientNotificationKind.WARNING)
                        return@launch
                    }
                    "approved" -> break
                    else -> {
                        _lanPairingBusy.value = false
                        val message = "The media server returned an unknown LAN activation status."
                        _lanError.value = message
                        notify(message, ClientNotificationKind.ERROR)
                        return@launch
                    }
                }
            }

            onHomeServerApproval(server, trimmedName)
        }
    }

    private suspend fun onHomeServerApproval(server: LanServer, name: String) {
        // Approval and catalog loading are separate operations. Persist
        // trust immediately so a slow first QUIC connection never asks
        // the user to repeat an activation that already succeeded.
        saveLanConnection(server, name)
        _lanPairingActivation.value = null
        notify("${server.name} approved this TV.", ClientNotificationKind.SUCCESS)
        connectLanServerNow(server, name, knownPaired = false)
    }

    fun cancelLanPairing() {
        lanPairingJob?.cancel()
        lanPairingJob = null
        _lanPairingBusy.value = false
        _lanPairingActivation.value = null
        _lanError.value = null
        _manualLanServer.value = null
    }

    private suspend fun connectLanServerNow(
        server: LanServer,
        clientName: String,
        knownPaired: Boolean,
        persistConnection: Boolean = true,
        /** The person pressed Connect (or Browse) for this server, as opposed to a
         * background reconnect. They are waiting for an answer. */
        userInitiated: Boolean = false,
    ): Boolean {
        _lanPairingBusy.value = true
        _lanError.value = null
        val name = clientName.ifBlank { "Fire TV" }
        // A temporary testing identity isn't on any SWARM list.
        val usesSwarm = cachedSwarms.isNotEmpty() && _testingMode.value == null
        val fingerprint = normalizeFingerprint(server.certFingerprint)
        val lanDevice = server.asSwarmDevice()
        val matchingRosterDevice = rosterServers.firstOrNull { it.fingerprint == fingerprint }?.device?.takeIf { usesSwarm }
        val device = matchingRosterDevice?.copy(
            online = true,
            metadata = matchingRosterDevice.metadata + lanDevice.metadata + ("connection_route" to "lan"),
        ) ?: lanDevice
        if (matchingRosterDevice != null) {
            catalogSession.preferDirect(device.deviceId)
            activeLanRoutes[device.deviceId] = LanRoute(
                fingerprint,
                lanDevice.metadata.getValue("peer_addr"),
            )
        }
        // This loads the whole library, so it gets the same time as Browse.
        // CatalogSession.refresh() bounds its own connection attempts (#47) and
        // allows one download up to 33 seconds. A shorter limit here cut a
        // 27,000-item library off at 25 seconds on a slow TV, which then said
        // it could not reach a server that was answering.
        val result = try {
            withTimeoutOrNull(CATALOG_LOAD_TIMEOUT_MS) {
                withContext(Dispatchers.IO) {
                    _firstLibraryLoad.value = !catalogSession.hasSavedLibrary(device.deviceId)
                    catalogSession.refresh(listOf(device), clientCertificate, clientKey)
                }
            }
        } finally {
            _firstLibraryLoad.value = false
        }
        _lanPairingBusy.value = false
        if (result == null || result.unreachable.isNotEmpty()) {
            // A server this TV has already paired with (the common case —
            // reselecting a server it streams from routinely) can still fail
            // one reconnect attempt to a route/ARP hiccup or a Wi-Fi blip
            // without anything actually being wrong: the device stays
            // trusted and any in-progress playback on its own connection is
            // unaffected. Surfacing a security-sounding error here was
            // misleading (#66) — it read as a real problem even while the
            // user was streaming successfully — so this case stays silent
            // and simply leaves the device as unreachable for this attempt;
            // the next resync/browse naturally retries. Only a device this
            // TV has never actually paired with gets an actionable message,
            // since that's the one case where LAN pairing genuinely helps.
            if (!knownPaired) {
                val message = "Could not reach ${server.name} on the local network. If it hasn't approved this TV, open LAN pairing on the media server and enter its code."
                _lanError.value = message
                notify(message, ClientNotificationKind.WARNING)
            } else if (userInitiated) {
                // Silence is right for a background reconnect (#66) but wrong when
                // the person just pressed Connect: "nothing happened" reads as a
                // broken button. Say it plainly, without the security wording
                // #66 removed, because nothing is wrong with the pairing.
                val message = "Couldn't reach ${server.name} right now. Make sure it is turned on and on the same network as this TV."
                _lanError.value = message
                notify(message, ClientNotificationKind.WARNING)
            } else {
                Log.w(logTag, "reconnect to already-paired LAN server ${server.name} failed; leaving it unreachable for this attempt")
            }
            return false
        }
        deviceId = deviceId ?: "lan-client-${certFingerprint.take(16)}"
        deviceName = name
        syncResolutionNotifications(listOf(device))
        lastKnownGenres = result.entries.flatMap { it.entry.genres }.distinct().sortedWith(String.CASE_INSENSITIVE_ORDER)
        if (persistConnection) saveLanConnection(server, name) else rememberPairedLanServer(server)
        markConnected(fingerprint)
        // It just answered, whatever the dashboard last knew about it. The
        // servers already in use stay: each one is independent of the others.
        reachedLanServers = reachedLanServers + fingerprint
        localSession = !usesSwarm
        val devices = dashboardDevices(if (usesSwarm) rosterServers.map { it.device } else emptyList())
        _state.value = (_state.value as? UiState.Dashboard)?.copy(devices = devices, connectionSetup = false)
            ?: UiState.Dashboard(devices)
        notify("Connected to ${server.name} over the local network.", ClientNotificationKind.SUCCESS)
        browseCatalog()
        return true
    }

    /** Stops using one server on this TV, keeping it in My Servers. Nothing else changes. */
    fun disconnectServer(fingerprint: String) {
        val key = normalizeFingerprint(fingerprint)
        val name = serverName(key)
        _disconnectedServerFingerprints.value = _disconnectedServerFingerprints.value + key
        serverDeviceIds(key).forEach(catalogSession::disconnect)
        viewModelScope.launch { disconnectedServerStore.setDisconnected(key, true) }
        notify("Disconnected $name from this TV.", ClientNotificationKind.WARNING)
    }

    fun reconnectServer(fingerprint: String) {
        val key = normalizeFingerprint(fingerprint)
        viewModelScope.launch {
            markConnected(key)
            refreshDashboardPresence()
        }
        notify("Reconnected ${serverName(key)}.", ClientNotificationKind.SUCCESS)
    }

    private suspend fun markConnected(fingerprint: String) {
        _disconnectedServerFingerprints.value = _disconnectedServerFingerprints.value - fingerprint
        disconnectedServerStore.setDisconnected(fingerprint, false)
        if (fingerprint in removedServers) {
            removedServers = removedServers - fingerprint
            disconnectedServerStore.setRemoved(fingerprint, false)
        }
    }

    /**
     * Takes one server off this TV, through SWARM and on the local network.
     * Using it again needs a new approval from it. Every other server keeps
     * working.
     */
    fun removeServer(fingerprint: String) {
        val key = normalizeFingerprint(fingerprint)
        val name = serverName(key)
        viewModelScope.launch {
            val leaving = swarmsToLeave(key, rosterServers)
            for (swarmId in leaving) {
                if (!leaveSwarm(swarmId, name)) return@launch
            }
            if (leaving.isNotEmpty()) {
                cachedSwarms = cachedSwarms.filterNot { it.id in leaving }
                connectionStore.updateSwarms(cachedSwarms)
            }
            // A list that couldn't be left or read would otherwise bring the server back.
            val listed = rosterServers.filter { it.fingerprint == key }
            val keepHidden = if (listed.isEmpty()) {
                cachedSwarms.isNotEmpty()
            } else {
                listed.any { (it.swarmIds - leaving).isNotEmpty() }
            }
            removedServers = if (keepHidden) removedServers + key else removedServers - key
            disconnectedServerStore.setRemoved(key, keepHidden)

            catalogLoadGeneration += 1
            for (id in serverDeviceIds(key)) {
                catalogSession.forget(id)
                activeLanRoutes.remove(id)
                notificationServers.remove(id)
            }
            pendingClientErrors.removeAll { normalizeFingerprint(it.device.certFingerprint) == key }
            rosterServers = rosterServers.filterNot { it.fingerprint == key }
            persistServers()
            forgetLanPairing(key)
            _disconnectedServerFingerprints.value = _disconnectedServerFingerprints.value - key
            _unreachableServerFingerprints.value = _unreachableServerFingerprints.value - key
            disconnectedServerStore.setDisconnected(key, false)
            showRemainingServers()
            notify("Removed $name from this TV.", ClientNotificationKind.SUCCESS)
        }
    }

    /** Returns false, having told the user why, if the service couldn't be asked. */
    private suspend fun leaveSwarm(swarmId: String, serverName: String): Boolean {
        val api = client ?: return true
        val token = accessToken ?: return true
        val device = deviceId ?: return true
        try {
            api.leaveSwarm(token, swarmId, device)
        } catch (error: StunClientError) {
            // Already off that server's list, which is what was asked for.
            if (error.removedThisTv) return true
            Log.w(logTag, "could not leave a server's device list", error)
            notify(
                "Couldn't remove $serverName because the SWARM service can't be reached. Try again later.",
                ClientNotificationKind.ERROR,
            )
            return false
        }
        return true
    }

    private suspend fun forgetLanPairing(fingerprint: String) {
        val (forgotten, kept) = _pairedLanServers.value.partition { normalizeFingerprint(it.certFingerprint) == fingerprint }
        _pairedLanServers.value = kept
        _pairedLanFingerprints.value = _pairedLanFingerprints.value - fingerprint
        reachedLanServers = reachedLanServers - fingerprint
        // The Room row's primary key is the raw fingerprint as it was saved.
        forgotten.forEach { lanConnectionStore.forget(it.certFingerprint) }
    }

    private fun showRemainingServers() {
        val current = _state.value as? UiState.Dashboard ?: return
        val usesSwarm = cachedSwarms.isNotEmpty()
        localSession = !usesSwarm && _pairedLanServers.value.isNotEmpty()
        _state.value = if (usesSwarm || localSession) {
            current.copy(devices = dashboardDevices(rosterServers.map { it.device }))
        } else {
            connectionSetupDashboard()
        }
    }

    /** A server added again after being removed is back, even where an older
     * list named it all along. */
    private suspend fun restoreRemovedServers(api: StunApiClient, token: String, swarmId: String) {
        if (removedServers.isEmpty()) return
        val roster = try {
            api.swarmDevices(token, swarmId)
        } catch (error: StunClientError) {
            Log.w(logTag, "could not check the added server's device list", error)
            return
        }
        roster.devices.filter { it.isMediaServer() }.forEach { markConnected(normalizeFingerprint(it.certFingerprint)) }
    }

    private fun serverName(fingerprint: String): String =
        rosterServers.firstOrNull { it.fingerprint == fingerprint }?.device?.name
            ?: (_pairedLanServers.value + latestLanServers)
                .firstOrNull { normalizeFingerprint(it.certFingerprint) == fingerprint }?.name
            ?: "the server"

    /** Every id this TV has used for one server: a server approved both ways has two. */
    private fun serverDeviceIds(fingerprint: String): Set<String> =
        rosterServers.filter { it.fingerprint == fingerprint }.mapTo(linkedSetOf()) { it.device.deviceId } +
            (_pairedLanServers.value + latestLanServers)
                .filter { normalizeFingerprint(it.certFingerprint) == fingerprint }
                .map { it.asSwarmDevice().deviceId }

    private fun isDisconnected(device: SwarmDevice): Boolean =
        normalizeFingerprint(device.certFingerprint) in _disconnectedServerFingerprints.value

    private fun effectiveCatalogDevices(roster: List<SwarmDevice>): List<SwarmDevice> =
        dashboardDevices(roster).filterNot(::isDisconnected)

    /** Dashboard counterpart of [effectiveCatalogDevices]: every server, with
     * the ones the user disconnected kept so they can be reconnected, servers
     * only approved over the local network added, and fresh mDNS routes
     * applied. */
    private fun dashboardDevices(roster: List<SwarmDevice>): List<SwarmDevice> {
        val baseRoster = roster.filterNot { it.metadata["lan_only"] == "true" }
        val rosterFingerprints = baseRoster.mapTo(mutableSetOf()) { normalizeFingerprint(it.certFingerprint) }
        val lanOnly = approvedLanServers()
            .filterNot { normalizeFingerprint(it.certFingerprint) in rosterFingerprints }
            .map { server ->
                val fingerprint = normalizeFingerprint(server.certFingerprint)
                val device = server.asSwarmDevice()
                device.copy(
                    online = fingerprint in reachedLanServers || (!localSession && isDiscovered(fingerprint)),
                    metadata = device.metadata + ("lan_only" to "true"),
                )
            }
        return baseRoster.map(::withPreferredLanRoute) + lanOnly
    }

    private fun isDiscovered(fingerprint: String): Boolean =
        latestLanServers.any { normalizeFingerprint(it.certFingerprint) == fingerprint }

    /** Servers that approved this TV over the local network, each at its
     * current address. A temporary testing identity is only known to the one
     * server it paired with. */
    private fun approvedLanServers(): List<LanServer> {
        val approved = if (_testingMode.value != null) {
            listOfNotNull(testingActivation?.first)
        } else {
            _pairedLanServers.value
        }
        return approved.map { preferDiscoveredLanServer(it, latestLanServers) }
    }

    private suspend fun loadPairedLanServers() {
        lanConnectionStore.all().asReversed().forEach { rememberPairedLanServer(it.server) }
    }

    /** Saves the address of any approved server that has moved (after a DHCP
     * or network change), returning the ones that had. Certificate identity,
     * not the address, is what authorizes it. */
    private fun adoptDiscoveredLanRoutes(): Set<String> {
        val clientName = deviceName ?: return emptySet()
        val moved = approvedLanServers() - _pairedLanServers.value.toSet()
        if (moved.isEmpty()) return emptySet()
        moved.forEach(::rememberPairedLanServer)
        if (_testingMode.value == null) {
            viewModelScope.launch { moved.forEach { lanConnectionStore.save(it, clientName) } }
        }
        return moved.mapTo(hashSetOf()) { normalizeFingerprint(it.certFingerprint) }
    }

    private suspend fun probeLanServer(server: LanServer): Boolean {
        val fingerprint = normalizeFingerprint(server.certFingerprint)
        val reachable = fingerprint !in _disconnectedServerFingerprints.value && try {
            withTimeoutOrNull(5_000) {
                withContext(Dispatchers.IO) {
                    catalogSession.probe(server.asSwarmDevice(), clientCertificate, clientKey)
                }
            } ?: false
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            Log.w(logTag, "could not probe a saved LAN server", error)
            false
        }
        reachedLanServers = if (reachable) reachedLanServers + fingerprint else reachedLanServers - fingerprint
        if (reachable) noteReachable(fingerprint)
        return reachable
    }

    /** Waits only until one answers, so a server that is switched off doesn't
     * hold up another's library. */
    private suspend fun anyLanServerReachable(): Boolean {
        val found = CompletableDeferred<Boolean>()
        val probes = approvedLanServers().map { server ->
            viewModelScope.launch { if (probeLanServer(server)) found.complete(true) }
        }
        viewModelScope.launch {
            probes.forEach { it.join() }
            found.complete(false)
        }
        return found.await()
    }

    /** Servers whose state nothing else reports: those SWARM doesn't list and,
     * unless discovery is all there is to go on, mDNS doesn't see. */
    private suspend fun probeUnlistedServers() = coroutineScope {
        val listed = rosterServers.mapTo(hashSetOf()) { it.fingerprint }
        approvedLanServers()
            .filter { server ->
                val fingerprint = normalizeFingerprint(server.certFingerprint)
                localSession || (fingerprint !in listed && !isDiscovered(fingerprint))
            }
            .forEach { launch { probeLanServer(it) } }
    }

    private fun refreshDashboardDevices() {
        val current = _state.value as? UiState.Dashboard ?: return
        if (current.connectionSetup) return
        val refreshed = dashboardDevices(current.devices)
        if (refreshed != current.devices) {
            val updated = current.copy(devices = refreshed)
            if (!current.devices.any(::isConnectedMediaServer) && refreshed.any(::isConnectedMediaServer)) {
                openCatalog(updated)
            } else {
                _state.value = updated
            }
        }
    }

    private fun withPreferredLanRoute(device: SwarmDevice): SwarmDevice {
        if (!device.isMediaServer()) return device
        val fingerprint = normalizeFingerprint(device.certFingerprint)
        val lan = latestLanServers.firstOrNull { normalizeFingerprint(it.certFingerprint) == fingerprint } ?: return device
        val direct = lan.asSwarmDevice()
        val route = LanRoute(fingerprint, direct.metadata.getValue("peer_addr"))
        if (activeLanRoutes.put(device.deviceId, route) != route) catalogSession.preferDirect(device.deviceId)
        return device.copy(
            online = true,
            metadata = device.metadata + direct.metadata + ("connection_route" to "lan"),
        )
    }

    private fun rememberPairedLanServer(server: LanServer) {
        val fingerprint = normalizeFingerprint(server.certFingerprint)
        _pairedLanFingerprints.value = _pairedLanFingerprints.value + fingerprint
        _pairedLanServers.value = listOf(server) + _pairedLanServers.value.filterNot {
            normalizeFingerprint(it.certFingerprint) == fingerprint
        }
    }

    private suspend fun saveLanConnection(server: LanServer, clientName: String) {
        lanConnectionStore.save(server, clientName)
        rememberPairedLanServer(server)
    }

    private suspend fun refreshDashboardPresence() {
        if (_state.value !is UiState.Dashboard) return
        coroutineScope {
            launch {
                probeUnlistedServers()
                refreshDashboardDevices()
            }
            if (!localSession) launch { loadRoster() }
        }
    }

    fun dismissError() {
        _state.value = connectionSetupDashboard()
    }

    fun openSettings() {
        val current = _state.value
        if (current !is UiState.Dashboard) return
        settingsReturnDashboard = current
        _state.value = UiState.Settings(
            deviceName = deviceName.orEmpty(),
            availableGenres = lastKnownGenres,
        )
    }

    /** Config-page edit: the locally-remembered device label — see [AndroidConnectionStore.updateDeviceName] for why this never renames the device on the server. */
    fun updateDeviceName(newName: String) {
        val current = _state.value
        if (current !is UiState.Settings) return
        val trimmed = newName.ifBlank { "Fire TV" }
        deviceName = trimmed
        _state.value = current.copy(deviceName = trimmed, error = null)
        viewModelScope.launch { connectionStore.updateDeviceName(trimmed) }
        notify("Device name saved.", ClientNotificationKind.SUCCESS)
    }

    fun backFromSettings() {
        val current = _state.value
        if (current !is UiState.Settings) return
        settingsReturnDashboard?.let { dashboard ->
            settingsReturnDashboard = null
            _state.value = dashboard.copy(demoAvailable = false)
            // A SWARM-backed session can refresh its roster after the screen
            // has changed. LAN-only sessions already have their authoritative
            // discovered server route and must not depend on this API call.
            if (!localSession) viewModelScope.launch { loadRoster() }
            return
        }
        _state.value = connectionSetupDashboard()
        if (!localSession) viewModelScope.launch { loadRoster() }
    }

    /** Connects to every server this TV uses and merges their catalogs — see [CatalogSession]. */
    fun browseCatalog() {
        val current = _state.value
        Log.i(logTag, "browseCatalog() called, current state=${current::class.simpleName}")
        if (current !is UiState.Dashboard) return
        openCatalog(current)
    }

    fun startBuzz(mode: String = "find_me_something") {
        val catalog = _state.value.embeddedCatalog() ?: return
        val server = catalog.devices.firstOrNull { device ->
            device.online && device.deviceType != DeviceType.CLIENT && isServerReachable(device.deviceId) &&
                catalog.entries.any { device.deviceId in it.sources }
        }?.let(::withPreferredLanRoute) ?: run {
            notify("Buzz needs a connected media server.", ClientNotificationKind.WARNING)
            return
        }
        if (mode == "choose") {
            _state.value = UiState.Buzz(catalog, server.deviceId, BuzzResponse(
                sessionId = "", screen = "mode", buzzText = "How should I pick tonight?",
                choices = listOf(
                    BuzzChoice("find_me_something", "Find Me Something"),
                    BuzzChoice("surprise_me", "Surprise Me"),
                    BuzzChoice("buzz_knows_best", "Buzz Knows Best"),
                ),
            ), loading = false)
            return
        }
        _state.value = UiState.Buzz(catalog, server.deviceId)
        sendBuzz(server, BuzzRequest(action = "start", value = mode))
    }

    fun answerBuzz(choiceId: String) {
        val current = _state.value as? UiState.Buzz ?: return
        val session = current.response?.sessionId ?: return
        if (session.isEmpty()) {
            _state.value = current.catalog
            startBuzz(choiceId)
            return
        }
        val server = current.catalog.devices.find { it.deviceId == current.serverId }?.let(::withPreferredLanRoute) ?: return
        _state.value = current.copy(loading = true, error = null)
        sendBuzz(server, BuzzRequest(action = "answer", sessionId = session, value = choiceId))
    }

    fun buzzAction(action: String) {
        val current = _state.value as? UiState.Buzz ?: return
        if (action == "back") {
            _state.value = current.catalog
            return
        }
        val response = current.response ?: return
        val mediaId = response.mediaId ?: return
        val server = current.catalog.devices.find { it.deviceId == current.serverId }?.let(::withPreferredLanRoute) ?: return
        if (action == "play") {
            viewModelScope.launch { runCatching { catalogSession.buzz(server, BuzzRequest(action = "play", sessionId = response.sessionId, mediaId = mediaId), clientCertificate, clientKey) } }
            val entry = current.catalog.entries.firstOrNull { merged ->
                current.serverId in merged.sources && merged.copyOn(current.serverId).entryKey == mediaId
            }
            if (entry == null) notify("That title is no longer in the catalog.", ClientNotificationKind.WARNING)
            else playEntry(entry, current.catalog, previousScreen = current)
            return
        }
        _state.value = current.copy(loading = true, error = null)
        sendBuzz(server, BuzzRequest(action = action, sessionId = response.sessionId, mediaId = mediaId))
    }

    fun backFromBuzz() {
        val current = _state.value as? UiState.Buzz ?: return
        _state.value = current.catalog
    }

    private fun sendBuzz(server: SwarmDevice, request: BuzzRequest) {
        viewModelScope.launch {
            val result = runCatching { catalogSession.buzz(server, request, clientCertificate, clientKey) }
            val current = _state.value as? UiState.Buzz ?: return@launch
            if (current.serverId != server.deviceId) return@launch
            result.fold(
                onSuccess = { response -> _state.value = current.copy(response = response ?: current.response, loading = false, error = null) },
                onFailure = { error -> _state.value = current.copy(loading = false, error = error.message ?: "Buzz is unavailable") },
            )
        }
    }

    /** Transitions directly from a resolved startup dashboard to Browse.
     * [current] does not need to have been published to [_state], which
     * prevents a one-frame SWARM-page flash during cold start. */
    private fun openCatalog(current: UiState.Dashboard, loadedEntries: List<MergedEntry>? = null) {
        catalogUpdatesJob?.cancel()
        // Resolve the route again at the point of use. This covers the narrow
        // startup interleaving where discovery populated latestLanServers
        // after the dashboard was restored but before its collector refreshed
        // the saved row. Certificate identity—not the old IP—authorizes it.
        adoptDiscoveredLanRoutes()
        val connectionDevices = effectiveCatalogDevices(current.devices)
        catalogLoadGeneration += 1
        val generation = catalogLoadGeneration
        noteUnreachable(emptyList())
        _state.value = UiState.Catalog(
            devices = connectionDevices,
            dashboardDevices = current.devices,
        )
        if (loadedEntries != null) {
            viewModelScope.launch {
                showCatalogEntries(generation, loadedEntries)
                if (generation == catalogLoadGeneration && openCatalogState() != null) {
                    startCatalogChangeFeed(connectionDevices)
                }
            }
            return
        }
        viewModelScope.launch {
            // Paint the last successful per-server snapshots first. On a
            // warm browse this avoids both a blank screen and dependence on
            // a large network response; refresh below only checks a compact
            // fingerprint unless the server's catalog actually changed.
            try {
                val cachedEntries = withContext(Dispatchers.IO) {
                    catalogSession.cachedEntries(connectionDevices, clientCertificate, clientKey)
                }
                if (cachedEntries.isNotEmpty()) {
                    showCatalogEntries(generation, cachedEntries)
                } else if (generation == catalogLoadGeneration) {
                    updateOpenCatalog { it.copy(firstLoad = true) }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Log.w(logTag, "could not read the saved library", error)
            }
            loadLiveCatalog(connectionDevices, generation)
            if (generation == catalogLoadGeneration && openCatalogState() != null) {
                startCatalogChangeFeed(connectionDevices)
            }
        }
    }

    /** Asks every server in [connectionDevices] for its library and applies the answers. */
    private suspend fun loadLiveCatalog(connectionDevices: List<SwarmDevice>, generation: Int) {
        try {
            // CatalogSession.refresh blocks on real network I/O (connect + one
            // request per server) — never run it on the Main dispatcher.
            //
            // Real bug, found live: refresh() itself fails open per-device
            // (a dead peer just lands in Result.unreachable), but nothing
            // ever bounded the *whole* call — PeerQuicClient.request has a
            // connect timeout but no read timeout on the response body, so
            // a manifest fetch that stalls partway through (or is just
            // very slow — a real library can now be thousands of entries,
            // far past anything tested on real hardware before) hung here
            // forever with `loading` never flipping back to false: an
            // infinite spinner with no visible error. refresh() now bounds
            // each manifest-fetch attempt itself (see
            // CatalogSession.MANIFEST_FETCH_TIMEOUT_MS, issue #100) so a
            // single stall converts into a fast per-attempt failure its
            // retry loop can recover from; CATALOG_LOAD_TIMEOUT_MS stays as
            // the whole-sequence backstop, mapping to the same "server(s)
            // not reachable" state the UI already renders for a normal
            // per-device failure rather than a wholly new error path.
            val result = withTimeoutOrNull(CATALOG_LOAD_TIMEOUT_MS) {
                withContext(Dispatchers.IO) {
                    catalogSession.refresh(
                        connectionDevices,
                        clientCertificate,
                        clientKey,
                        CATALOG_SERVER_TIMEOUT_MS.takeIf { connectionDevices.size > 1 },
                    ) { soFar ->
                        if (soFar.entries.isNotEmpty()) {
                            withContext(Dispatchers.Main) { showCatalogEntries(generation, soFar.entries) }
                        }
                    }
                }
            }
            // Same "which devices were actually dialed" filter refresh()
            // itself applies, so a timeout reports what a completed refresh
            // would have.
            val servers = connectionDevices.filter { it.deviceType != DeviceType.CLIENT }
            val unreachable = result?.unreachable ?: servers
            if (generation == catalogLoadGeneration) {
                noteUnreachable(unreachable)
                reachedLanServers = reachedLanServers + (servers - unreachable.toSet())
                    .filter { it.metadata["lan_only"] == "true" }
                    .map { normalizeFingerprint(it.certFingerprint) }
                if (result != null) showCatalogEntries(generation, result.entries)
                updateOpenCatalog { catalog ->
                    catalog.copy(
                        // Whatever the list said beforehand, these just answered.
                        devices = catalog.devices.map { if (it in servers && it !in unreachable) it.copy(online = true) else it },
                        loading = false,
                        unreachable = unreachable,
                    )
                }
            }
            if (result == null) {
                Log.w(logTag, "browseCatalog() timed out waiting on ${connectionDevices.size} device(s)")
                servers.forEach { server ->
                    reportClientError(
                        device = server,
                        message = "Catalog loading timed out after ${CATALOG_LOAD_TIMEOUT_MS / 1000} seconds.",
                        context = catalogFailureContext(server, servers.size, "timeout"),
                    )
                }
            } else {
                Log.i(logTag, "browseCatalog() refresh done: entries=${result.entries.size} unreachable=${result.unreachable.size}")
                result.unreachable.forEach { activeLanRoutes.remove(it.deviceId) }
                result.failures.forEach { failure ->
                    reportClientError(
                        device = failure.device,
                        message = "Catalog loading failed: ${failure.detail}",
                        context = catalogFailureContext(failure.device, servers.size, "manifest"),
                    )
                }
                syncResolutionNotifications(servers - result.unreachable.toSet())
                if (result.entries.isNotEmpty() || result.unreachable.isEmpty()) flushPendingClientErrors()
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            // A saved server can disappear between restoration and the
            // first catalog request. Network failures normally become
            // Result.unreachable inside CatalogSession, but guard this
            // outer coroutine as well so an unexpected transport/cache
            // exception can never terminate the Android process.
            Log.e(logTag, "catalog loading failed without a result", error)
            if (generation == catalogLoadGeneration) {
                val servers = connectionDevices.filter { it.deviceType != DeviceType.CLIENT }
                noteUnreachable(servers)
                updateOpenCatalog { it.copy(loading = false, unreachable = servers) }
            }
            notify("The media server is not reachable right now.", ClientNotificationKind.WARNING)
        }
    }

    private fun libraryHolders() = LibraryHolders(_state.value, _minimizedPlayer.value, pendingPlaybackReplacement)

    private fun replaceHolders(holders: LibraryHolders) {
        _minimizedPlayer.value = holders.music
        pendingPlaybackReplacement = holders.starting
        _state.value = holders.screen
    }

    /** The library behind whatever screen is up, if one is open. */
    private fun openCatalogState(): UiState.Catalog? = libraryHolders().open

    /** The library as it is now for the request to play numbered [request], which can
     * outlast the screen it was made from. Null if nothing holds a copy any more. */
    private fun libraryBehindRequest(request: Long): UiState.Catalog? = openCatalogState()
        ?: pendingPlaybackReplacement?.takeIf { it.requestGeneration == request }?.player?.heldCatalog()

    /** Changes the open library everywhere a copy is held, so that no way back
     * to it (from a page, a stream or minimized music) shows an older one. */
    private fun updateOpenCatalog(change: (UiState.Catalog) -> UiState.Catalog) {
        val holders = libraryHolders()
        val catalog = change(holders.open ?: return)
        replaceHolders(holders.map { replaceEmbeddedCatalog(it, catalog) })
    }

    private suspend fun showCatalogEntries(generation: Int, entries: List<MergedEntry>) {
        if (generation == catalogLoadGeneration) publishCatalogUpdate(entries)
    }

    private fun noteUnreachable(devices: List<SwarmDevice>) {
        val fingerprints = devices.mapTo(hashSetOf()) { normalizeFingerprint(it.certFingerprint) }
        _unreachableServerFingerprints.value = fingerprints
        reachedLanServers = reachedLanServers - fingerprints
    }

    private fun noteReachable(fingerprint: String) {
        _unreachableServerFingerprints.value = _unreachableServerFingerprints.value - fingerprint
    }

    /** A server named as out of reach has replied: take the notice down. */
    private fun noteAnswered(server: SwarmDevice) {
        val fingerprint = normalizeFingerprint(server.certFingerprint)
        if (fingerprint !in _unreachableServerFingerprints.value) return
        noteReachable(fingerprint)
        if (server.metadata["lan_only"] == "true") reachedLanServers = reachedLanServers + fingerprint
        fun same(device: SwarmDevice) = normalizeFingerprint(device.certFingerprint) == fingerprint
        updateOpenCatalog { catalog ->
            catalog.copy(
                devices = catalog.devices.map { if (same(it)) it.copy(online = true) else it },
                unreachable = catalog.unreachable.filterNot(::same),
            )
        }
    }

    private fun isServerReachable(serverId: String): Boolean {
        val unreachable = _unreachableServerFingerprints.value
        return unreachable.isEmpty() ||
            openCatalogState()?.devices?.none {
                it.deviceId == serverId && normalizeFingerprint(it.certFingerprint) in unreachable
            } != false
    }

    /** The servers to ask for [entry], best first. */
    private fun sourcesFor(entry: MergedEntry, catalog: UiState.Catalog): List<SwarmDevice> =
        entry.sourcesByPreference(::isServerReachable)
            .mapNotNull { id -> catalog.devices.find { it.deviceId == id } }
            .filterNot(::isDisconnected)
            .map(::withPreferredLanRoute)

    /**
     * Keeps one long-held request open to each media server. Deltas are
     * merged into the existing screen state; no loading flag or navigation
     * transition is involved, so Compose updates only the affected content.
     */
    private fun startCatalogChangeFeed(devices: List<SwarmDevice>) {
        catalogUpdatesJob?.cancel()
        val servers = devices.filter { it.deviceType != DeviceType.CLIENT }
        catalogUpdatesJob = viewModelScope.launch {
            servers.forEach { server ->
                launch {
                    while (openCatalogState() != null) {
                        val poll = catalogSession.pollChanges(
                            server,
                            devices,
                            clientCertificate,
                            clientKey,
                        )
                        if (poll.answered) noteAnswered(server)
                        if (!poll.supported) break
                        poll.entries?.let { publishCatalogUpdate(it) }
                        // A normal quiet poll already waits twenty seconds;
                        // this small floor prevents a failed connection from
                        // becoming a tight reconnect loop.
                        delay(250)
                    }
                }
            }
        }
    }

    /**
     * Puts [entries] into every screen that holds the library. The filtering and
     * regrouping happen off the main thread, and the screens change only once
     * they are ready. Returns when a catalog at least this new is in place.
     */
    private suspend fun publishCatalogUpdate(entries: List<MergedEntry>) {
        val received = ++catalogReceived
        latestCatalogEntries = entries
        latestCatalogGeneration = catalogLoadGeneration
        // Leaving the library ends the caller, but minimized music still has a
        // copy that needs this.
        withContext(NonCancellable) {
            catalogApplyLock.withLock {
                while (catalogApplied < received) applyLatestCatalog()
            }
        }
    }

    private suspend fun applyLatestCatalog() {
        val taking = catalogReceived
        val generation = latestCatalogGeneration
        val entries = latestCatalogEntries
        val genres = withContext(Dispatchers.Default) {
            entries.flatMap { it.entry.genres }.distinct().sortedWith(String.CASE_INSENSITIVE_ORDER)
        }
        val restriction = _kidModeSettings.value
        swapLibraries(restriction, { generation == catalogLoadGeneration && taking == catalogReceived }) { holders ->
            val open = holders.open
            if (open == null) {
                // Minimized music still leads back to the library it was started
                // from. That one gains nothing, but may have to lose a title.
                withoutBlocked(holders, restriction, entries)
            } else {
                val catalog = open.copy(
                    entries = applyKidMode(entries, restriction),
                    loading = false,
                    restriction = restriction,
                )
                holders.map { replaceEmbeddedCatalog(it, catalog) }
            }
        }
        lastKnownGenres = genres
        catalogApplied = taking
    }

    /**
     * Works out off the main thread what [change] makes of everything that holds
     * the library, then puts it all in place together with [rules], the Kid Mode
     * rules it was made under. So nothing made under other rules is left to show
     * once they count. Gives up if [wanted] stops being true meanwhile. Call it
     * holding [catalogApplyLock].
     */
    private suspend fun swapLibraries(
        rules: KidModeSettings?,
        wanted: () -> Boolean = { true },
        change: (LibraryHolders) -> LibraryHolders,
    ) {
        while (wanted()) {
            val before = libraryHolders()
            val previousPage = catalogPages.page.takeIf { rules?.enabled == true }
            val (after, refreshed) = withContext(Dispatchers.Default) {
                val after = change(before)
                // A rating correction can remove a title without changing the rules.
                // Prepare a safe page before the new library becomes visible, even
                // if the viewer is away from the library when the correction arrives.
                val next = after.open ?: after.music?.heldCatalog()
                after to if (next == null) null else previousPage?.let {
                    prepareCatalogPage(it.input.copy(entries = next.entries, restriction = rules), it)
                }
            }
            if (!wanted()) return
            // The viewer may have moved on meanwhile: start over from where they are now.
            if (!before.sameAs(libraryHolders()) || (rules?.enabled == true && previousPage !== catalogPages.page)) continue
            _kidModeSettings.value = rules
            catalogPages.refreshed = refreshed
            replaceHolders(after)
            stopWhatKidModeHides()
            return
        }
    }

    /** Rebuilds derived shelves around a new catalog while preserving the
     * viewer's current screen, selected artist/show/season, and playback.
     * With Kid Mode on, a page whose title has left the library gives way to
     * the one it was opened from: its rating may be why it left. */
    private fun replaceEmbeddedCatalog(state: UiState, catalog: UiState.Catalog): UiState {
        // The same titles group the same way. A server's status can change on
        // the main thread, so that alone must never regroup the library.
        val sameTitles = state.embeddedCatalog()?.entries === catalog.entries
        val keepMissing = catalog.restriction?.enabled != true
        return when (state) {
            is UiState.Catalog -> catalog
            is UiState.ArtistShelf -> state.copy(
                catalog = catalog,
                artists = if (sameTitles) state.artists
                else if (state.scopedToGenre) artistsForBrowseAll(catalog.entries, state.title)
                else CatalogGrouping.groupTracksByArtistAlbum(catalog.entries),
            )
            is UiState.MovieShelf -> state.copy(
                catalog = catalog,
                movies = if (sameTitles) state.movies
                else if (state.scopedToGenre) moviesForBrowseAll(catalog.entries, state.title)
                else CatalogGrouping.movies(catalog.entries),
            )
            is UiState.ShowShelf -> state.copy(
                catalog = catalog,
                shows = if (sameTitles) state.shows
                else if (state.scopedToGenre) showsForBrowseAll(catalog.entries, state.title)
                else CatalogGrouping.browsableShows(catalog.entries),
            )
            is UiState.ArtistAlbums -> {
                val artists = if (sameTitles) state.artists
                else state.genreScope?.let { artistsForBrowseAll(catalog.entries, it) }
                    ?: CatalogGrouping.groupTracksByArtistAlbum(catalog.entries)
                val previous = replaceEmbeddedCatalog(state.previous, catalog)
                state.copy(
                    previous = previous,
                    catalog = catalog,
                    artists = artists,
                    artist = if (sameTitles) state.artist
                    else artists.find { it.artist == state.artist.artist }
                        ?: state.artist.takeIf { keepMissing }
                        ?: return previous,
                )
            }
            is UiState.ShowSeasons -> {
                // Unscoped fallback (no genre) routes through CatalogGrouping.browsableShows,
                // the previewSeasons-filtered composition of
                // CatalogGrouping.groupEpisodesByShowSeason(catalog.entries).
                val shows = if (sameTitles) state.shows
                else state.genreScope?.let { showsForBrowseAll(catalog.entries, it) }
                    ?: CatalogGrouping.browsableShows(catalog.entries)
                val previous = replaceEmbeddedCatalog(state.previous, catalog)
                val show = if (sameTitles) state.show
                else shows.find { it.show == state.show.show }
                    ?: state.show.takeIf { keepMissing }
                    ?: return previous
                state.copy(
                    previous = previous,
                    catalog = catalog,
                    shows = shows,
                    show = show,
                    selectedSeason = if (sameTitles) state.selectedSeason else state.selectedSeason?.let { selected ->
                        show.seasons.find { it.season == selected.season } ?: selected.takeIf { keepMissing }
                    },
                )
            }
            is UiState.MovieDetail -> {
                val previous = replaceEmbeddedCatalog(state.previous, catalog)
                val entry = if (sameTitles) state.entry
                else catalog.entries.find { it.fingerprint == state.entry.fingerprint }
                    ?: state.entry.takeIf { keepMissing }
                    ?: return previous
                state.copy(
                    previous = previous,
                    entry = entry,
                    extras = if (sameTitles) state.extras else CatalogGrouping.movieExtras(entry, catalog.entries),
                )
            }
            is UiState.Buzz -> state.copy(catalog = catalog)
            is UiState.PreparingPlayback -> state.copy(
                previous = replaceEmbeddedCatalog(state.previous, catalog),
                prepared = state.prepared?.let { replaceEmbeddedCatalog(it, catalog) as? UiState.Player },
            )
            is UiState.Player ->
                queueOnlyListed(state, catalog).copy(previous = replaceEmbeddedCatalog(state.previous, catalog))
            else -> state
        }
    }

    /** With Kid Mode on, only what is in [catalog] can still play after [player] or be suggested beside it. */
    private fun queueOnlyListed(player: UiState.Player, catalog: UiState.Catalog): UiState.Player {
        val sameTitles = player.previous.embeddedCatalog()?.entries === catalog.entries
        if (sameTitles || catalog.restriction?.enabled != true) return player
        val listed = catalog.entries.mapTo(hashSetOf()) { it.fingerprint }
        fun after(entry: MergedEntry, next: MergedEntry?) = next?.let {
            if (it.fingerprint in listed) it else nextInQueue(entry, player.previous, catalog.entries)
        }
        return player.copy(
            nextEntry = after(player.entry, player.nextEntry),
            preloadedNext = player.preloadedNext?.let { it.copy(nextEntry = after(it.entry, it.nextEntry)) },
            recommendations = player.recommendations.filter { it.fingerprint in listed },
        )
    }

    /** [entry]'s artwork from a server that has it and can be reached, if any. */
    private fun artUrl(entry: MergedEntry, kind: String, width: Int? = null): String? {
        val serverId = entry.sourcesByPreference(::isServerReachable)
            .firstOrNull { entry.copyOn(it).artworkEtag != null } ?: return null
        val copy = entry.copyOn(serverId)
        val size = width?.let { "&w=$it" }.orEmpty()
        return catalogSession.urlFor(serverId, "/art/${copy.entryKey}/$kind?v=${copy.artworkEtag}$size")
    }

    /**
     * The proxy URL for [entry]'s artwork, or null if it never scraped any
     * (`artworkEtag == null` — no point spending a request finding that
     * out). Movies/episodes use the `poster` kind, tracks `cover` — the
     * scraper (`swarm-media`) always writes exactly one of those per kind
     * of entry, per `docs/PROTOCOL.md`'s artwork section.
     */
    fun artworkUrl(entry: MergedEntry): String? =
        artUrl(entry, if (entry.entry.kind == MediaKind.TRACK) "cover" else "poster", 320)

    /** The poster TMDB provides for this episode's season. */
    fun seasonArtworkUrl(entry: MergedEntry): String? = artUrl(entry, "season", 320)

    /** The landscape still TMDB provides for this specific episode. */
    fun episodeArtworkUrl(entry: MergedEntry): String? = artUrl(entry, "backdrop", 480)

    /** Full-resolution poster/cover for detail and now-playing screens. */
    fun fullArtworkUrl(entry: MergedEntry): String? =
        artUrl(entry, if (entry.entry.kind == MediaKind.TRACK) "cover" else "poster")

    /** Movie/episode backdrop art for detail screens — best-effort, same gate as [artworkUrl]; a 404 (backdrop never scraped) just fails the image load silently, same as this app's existing artwork handling. */
    fun backdropUrl(entry: MergedEntry): String? = artUrl(entry, "backdrop")

    /** A small picture of what [player] is showing at [secs]. A server from before it could make them answers 404. */
    fun sceneFrameUrl(player: UiState.Player, secs: Long): String =
        catalogSession.urlFor(player.serverId, "/frame/${player.entry.copyOn(player.serverId).entryKey}/$secs")

    /** Track-only fallback visual for the music player when no cover art was scraped — an artist photo reads better as "something to look at" than a blank/placeholder square. Same best-effort gate as [artworkUrl]; a 404 just fails the image load silently. */
    fun artistPhotoUrl(entry: MergedEntry): String? = artUrl(entry, "artist")

    /** Shelf-sized artist photo; keeps browse cards from decoding the full-resolution source image. */
    fun artistPhotoThumbnailUrl(entry: MergedEntry): String? = artUrl(entry, "artist", 320)

    /**
     * Negotiates a budgeted direct/HLS session on the first connected
     * source, resuming where a previous watch left off unless it was
     * already finished. Callable from the top-level [Catalog] screen or
     * from any of the hierarchical browse/detail screens built on top of
     * it — the exact current screen (not just its embedded [Catalog]) is
     * what Back returns to, see [UiState.Player.previous].
     */
    fun play(entry: MergedEntry, startPaused: Boolean = false) {
        val current = _state.value
        val catalog = current.embeddedCatalog() ?: return
        stopBrowsePreview()
        playEntry(
            entry,
            catalog,
            previousScreen = current,
            replaceSession = _minimizedPlayer.value,
            startPaused = startPaused,
        )
    }

    /** Replaces the active movie/episode from its pause-screen recommendation shelf. */
    fun playPauseRecommendation(entry: MergedEntry) {
        val current = _state.value as? UiState.Player ?: return
        if (current.entry.entry.kind == MediaKind.TRACK || entry.entry.kind == MediaKind.TRACK) return
        val catalog = current.previous.embeddedCatalog() ?: return
        playEntry(
            entry = entry,
            catalog = catalog,
            previousScreen = current.previous,
            replaceSession = current,
        )
    }

    /**
     * Begins a preview for the currently focused browse card. Requests are
     * serialized: fast D-pad movement only changes the latest requested
     * entry, and any negotiation that finishes after focus moved is released
     * immediately instead of leaking a transcode/upload slot.
     */
    fun startBrowsePreview(entry: MergedEntry) {
        if (_state.value.browsePreviewCatalog() == null) return
        requestedBrowsePreview = entry
        if (_browsePreview.value?.entryKey == entry.entry.entryKey || browsePreviewWorker?.isActive == true) return

        browsePreviewWorker = viewModelScope.launch {
            while (true) {
                val requested = requestedBrowsePreview?.takeUnless(::kidModeHides) ?: return@launch
                if (_browsePreview.value?.entryKey == requested.entry.entryKey) return@launch
                browsePreviewReleaseJob?.join()

                val catalog = _state.value.browsePreviewCatalog() ?: return@launch
                val device = sourcesFor(requested, catalog).firstOrNull() ?: return@launch
                val serverId = device.deviceId
                val startPositionSecs = randomPreviewStart(requested)
                val selectionResult = runCatching {
                    withContext(Dispatchers.IO) {
                        catalogSession.preparePlayback(
                            device = device,
                            entryKey = requested.copyOn(serverId).entryKey,
                            startPositionSecs = startPositionSecs,
                            clientCertificate = clientCertificate,
                            clientKey = clientKey,
                            capabilities = playbackCapabilities,
                            preview = true,
                        )
                    }
                }
                val selection = selectionResult.getOrNull()
                if (selection == null) {
                    // Hover previews are enhancement-only. Keep the artwork
                    // visible and avoid a user-facing playback error/toast if
                    // a server is temporarily busy or this file cannot play.
                    Log.w(
                        logTag,
                        "browse preview negotiation failed for ${requested.entry.entryKey}",
                        selectionResult.exceptionOrNull(),
                    )
                    if (requestedBrowsePreview?.entry?.entryKey == requested.entry.entryKey) {
                        requestedBrowsePreview = null
                        return@launch
                    }
                    continue
                }

                if (requestedBrowsePreview?.entry?.entryKey != requested.entry.entryKey ||
                    _state.value.browsePreviewCatalog() == null || kidModeHides(requested)
                ) {
                    runCatching {
                        releasePlaybackSessionNow(catalog, serverId, selection.sessionId)
                    }.onFailure { Log.w(logTag, "failed to release superseded browse preview", it) }
                    continue
                }

                browsePreviewCatalog = catalog
                _browsePreview.value = BrowsePreview(
                    entryKey = requested.entry.entryKey,
                    url = selection.url,
                    maxBitrate = selection.maxBitrate,
                    seekPositionSecs = if (selection.mode == PlaybackMode.HLS) 0L else startPositionSecs,
                    serverId = serverId,
                    sessionId = selection.sessionId,
                )
                return@launch
            }
        }
        trackPendingPlayback(browsePreviewWorker)
    }

    /** Stop and forget the active preview when focus leaves its card. */
    fun stopBrowsePreview() {
        requestedBrowsePreview = null
        val preview = _browsePreview.value ?: return
        _browsePreview.value = null
        val catalog = browsePreviewCatalog
        browsePreviewCatalog = null
        if (!preview.released && catalog != null) scheduleBrowsePreviewRelease(catalog, preview)
    }

    /** Called after 30 seconds of rendered preview. The UI collapses back to
     * box art while this releases the server-side stream reservation. */
    fun finishBrowsePreview(sessionId: String) {
        val preview = _browsePreview.value?.takeIf { it.sessionId == sessionId && !it.released } ?: return
        _browsePreview.value = preview.copy(released = true)
        browsePreviewCatalog?.let { scheduleBrowsePreviewRelease(it, preview) }
    }

    private fun scheduleBrowsePreviewRelease(catalog: UiState.Catalog, preview: BrowsePreview) {
        val prior = browsePreviewReleaseJob
        browsePreviewReleaseJob = viewModelScope.launch {
            prior?.join()
            runCatching {
                releasePlaybackSessionNow(catalog, preview.serverId, preview.sessionId)
            }.onFailure { Log.w(logTag, "failed to release browse preview ${preview.sessionId}", it) }
        }
    }

    private fun randomPreviewStart(entry: MergedEntry): Long {
        return previewStartSeconds(
            durationSecs = entry.entry.durationSecs,
            fraction = Random.nextDouble(from = 0.20, until = 0.35),
        )
    }

    /**
     * Starts the next episode's server stream as soon as the current episode
     * reaches ENDED. The finished reservation is released first so this also
     * works against a server with only one available transcode/upload slot.
     * Failures stay silent here: preloading is an optimization, and [playNext]
     * retries through the normal user-visible negotiation path if needed.
     */
    fun preloadNextEpisode(sessionId: String) {
        val current = _state.value as? UiState.Player ?: return
        val next = current.nextEntry?.takeUnless(::kidModeHides) ?: return
        if (current.sessionId != sessionId || current.entry.entry.kind != MediaKind.EPISODE) return
        if (current.preloadedNext != null || nextEpisodePreloadJob?.isActive == true) return
        val catalog = current.previous.embeddedCatalog() ?: return

        val job = viewModelScope.launch {
            val released = if (current.sessionReleased) {
                true
            } else {
                runCatching {
                    releasePlaybackSessionNow(catalog, current.serverId, current.sessionId)
                }.onFailure {
                    Log.w(logTag, "failed to release ended episode ${current.sessionId} before preloading", it)
                }.isSuccess
            }

            val stillCurrent = (_state.value as? UiState.Player)
                ?.takeIf { it.sessionId == current.sessionId && it.nextEntry?.entry?.fingerprint == next.entry.fingerprint }
                ?: return@launch
            if (released && !stillCurrent.sessionReleased) {
                _state.value = stillCurrent.copy(sessionReleased = true)
            }

            val device = sourcesFor(next, catalog).firstOrNull() ?: return@launch
            val serverId = device.deviceId
            val resumePositionSecs = watchStateStore.getForEntry(next.entry)
                ?.takeUnless { it.watched }
                ?.positionSecs
                ?: 0.0
            val selection = runCatching {
                withContext(Dispatchers.IO) {
                    catalogSession.preparePlayback(
                        device,
                        next.copyOn(serverId).entryKey,
                        resumePositionSecs.toLong(),
                        clientCertificate,
                        clientKey,
                        capabilities = playbackCapabilities,
                    )
                }
            }.onFailure {
                Log.w(logTag, "next-episode preload failed for ${next.entry.entryKey}", it)
            }.getOrNull() ?: return@launch

            val currentAfterNegotiation = (_state.value as? UiState.Player)
                ?.takeIf { it.sessionId == current.sessionId && it.nextEntry?.entry?.fingerprint == next.entry.fingerprint }
            if (currentAfterNegotiation == null) {
                runCatching {
                    releasePlaybackSessionNow(catalog, serverId, selection.sessionId)
                }.onFailure { Log.w(logTag, "failed to release abandoned next-episode preload", it) }
                return@launch
            }

            val isHls = selection.mode == PlaybackMode.HLS
            // The library may have changed meanwhile.
            val library = currentAfterNegotiation.previous.embeddedCatalog() ?: catalog
            val followingEntry = CatalogGrouping.nextEpisode(
                next,
                CatalogGrouping.groupEpisodesByShowSeason(
                    playbackQueueEntries(current.previous, library.entries, MediaKind.EPISODE),
                ),
            )
            _state.value = currentAfterNegotiation.copy(
                preloadedNext = PreparedEpisodePlayback(
                    url = selection.url,
                    title = next.entry.displayTitle(),
                    playbackMode = selection.mode,
                    fingerprint = next.entry.fingerprint,
                    resumePositionSecs = if (isHls) 0.0 else resumePositionSecs,
                    positionOffsetSecs = if (isHls) resumePositionSecs else 0.0,
                    maxBitrate = selection.maxBitrate,
                    mediaDurationSecs = next.entry.durationSecs,
                    entry = next,
                    nextEntry = followingEntry,
                    serverId = serverId,
                    sessionId = selection.sessionId,
                    subtitles = selection.subtitles,
                    onHomeNetwork = selection.onHomeNetwork,
                ),
                sessionReleased = currentAfterNegotiation.sessionReleased || released,
            )
        }
        nextEpisodePreloadSessionId = sessionId
        nextEpisodePreloadJob = job
        job.invokeOnCompletion {
            viewModelScope.launch {
                if (nextEpisodePreloadSessionId == sessionId) {
                    nextEpisodePreloadSessionId = null
                }
                if (continueAfterPreloadSessionId == sessionId) {
                    continueAfterPreloadSessionId = null
                    playNext()
                }
            }
        }
    }

    /**
     * Negotiates the next track's stream while the current one is still
     * playing so the hoisted music player can append it as a second
     * playlist item and cross into it with no gap or buffering screen
     * (#160). Unlike [preloadNextEpisode] the current session is *not*
     * released first — the song is still playing — so this needs a server
     * with a spare stream slot; if none is available the negotiation just
     * fails quietly and [playNext] falls back to the normal path. Safe to
     * call repeatedly (on every position tick near the end of a track); it
     * no-ops while a preload is already done or in flight for this session.
     */
    fun preloadNextTrack(sessionId: String) {
        val current = activePlayerSession() ?: return
        if (current.sessionId != sessionId || current.entry.entry.kind != MediaKind.TRACK) return
        // Repeat-song loops the current stream in the player itself, so
        // there is nothing to negotiate ahead — don't reserve a spare
        // server slot for a track that won't play until the user skips.
        if (_repeatMode.value == RepeatMode.ONE) return
        val next = current.nextEntry?.takeUnless(::kidModeHides) ?: return
        if (next.entry.fingerprint == current.entry.entry.fingerprint) return
        if (current.preloadedNext != null || nextTrackPreloadJob?.isActive == true) return
        val catalog = current.previous.embeddedCatalog() ?: return
        val device = sourcesFor(next, catalog).firstOrNull() ?: return
        val serverId = device.deviceId

        val job = viewModelScope.launch {
            // Queue transitions are new listens, not explicit Resume
            // actions. Reusing a saved position here can make a successor
            // whose last listen stopped near its end play only its final
            // seconds (#249).
            val resumePositionSecs = 0.0
            val selection = runCatching {
                withContext(Dispatchers.IO) {
                    catalogSession.preparePlayback(
                        device,
                        next.copyOn(serverId).entryKey,
                        resumePositionSecs.toLong(),
                        clientCertificate,
                        clientKey,
                        capabilities = playbackCapabilities,
                    )
                }
            }.onFailure {
                Log.w(logTag, "next-track preload failed for ${next.entry.entryKey}", it)
            }.getOrNull() ?: return@launch

            val stillCurrent = (activePlayerSession())
                ?.takeIf { it.sessionId == current.sessionId && it.nextEntry?.entry?.fingerprint == next.entry.fingerprint }
            if (stillCurrent == null || stillCurrent.preloadedNext != null) {
                runCatching { releasePlaybackSessionNow(catalog, serverId, selection.sessionId) }
                    .onFailure { Log.w(logTag, "failed to release abandoned next-track preload", it) }
                return@launch
            }
            val isHls = selection.mode == PlaybackMode.HLS
            val library = stillCurrent.previous.embeddedCatalog() ?: catalog
            val following = CatalogGrouping.nextTrack(
                next,
                CatalogGrouping.groupTracksByArtistAlbum(
                    playbackQueueEntries(current.previous, library.entries, MediaKind.TRACK),
                ),
                _shuffleMode.value,
                _repeatMode.value,
            )
            val prepared = PreparedEpisodePlayback(
                url = selection.url,
                title = next.entry.displayTitle(),
                playbackMode = selection.mode,
                fingerprint = next.entry.fingerprint,
                resumePositionSecs = if (isHls) 0.0 else resumePositionSecs,
                positionOffsetSecs = if (isHls) resumePositionSecs else 0.0,
                maxBitrate = selection.maxBitrate,
                mediaDurationSecs = next.entry.durationSecs,
                entry = next,
                nextEntry = following,
                serverId = serverId,
                sessionId = selection.sessionId,
                subtitles = selection.subtitles,
                lyrics = selection.lyrics,
                onHomeNetwork = selection.onHomeNetwork,
            )
            if (_minimizedPlayer.value?.sessionId == current.sessionId) {
                _minimizedPlayer.value = _minimizedPlayer.value?.copy(preloadedNext = prepared)
            } else if ((_state.value as? UiState.Player)?.sessionId == current.sessionId) {
                _state.value = (_state.value as UiState.Player).copy(preloadedNext = prepared)
            } else {
                runCatching { releasePlaybackSessionNow(catalog, serverId, selection.sessionId) }
            }
        }
        nextTrackPreloadSessionId = sessionId
        nextTrackPreloadJob = job
        job.invokeOnCompletion {
            if (nextTrackPreloadSessionId == sessionId) nextTrackPreloadSessionId = null
        }
    }

    /**
     * Finds and plays whatever comes after the *currently active* session's
     * entry — [UiState.Player.entry] if the full player screen is showing,
     * or [minimizedPlayer]'s if music is playing in the background while
     * the user browses elsewhere (see [activePlayerSession]). No-op if
     * neither is active or there's no next entry ([UiState.Player.nextEntry],
     * from [CatalogGrouping.nextEpisode]/[CatalogGrouping.nextTrack]).
     * A prepared episode is promoted directly, preserving the ExoPlayer
     * buffer built during the Continue countdown.
     */
    fun playNext() {
        val current = activePlayerSession() ?: return
        val next = current.nextEntry ?: return
        val catalog = current.previous.embeddedCatalog() ?: return
        val wasMinimized = _minimizedPlayer.value != null
        // A track prepared ahead of time (#160) is promoted directly whether
        // the full screen or the mini-player is showing — the hoisted music
        // player, keyed on [UiState.Player.musicQueueId], already has this
        // exact stream appended and buffered, so there is no re-negotiation
        // and no re-buffer. An episode's preload only applies on the full
        // screen (its buffer lives in PlayerScreen's own player).
        val preloaded = current.preloadedNext
        if (preloaded != null && preloaded.fingerprint == next.entry.fingerprint &&
            (current.entry.entry.kind == MediaKind.TRACK || !wasMinimized)
        ) {
            if (!current.sessionReleased) {
                releasePlaybackSession(catalog, current.serverId, current.sessionId)
            }
            val promoted = preloaded.toPlayerState(current.previous, musicQueueId = current.musicQueueId)
            activePlaybackSessionStartedAtMs = SystemClock.elapsedRealtime()
            if (wasMinimized) _minimizedPlayer.value = promoted else _state.value = promoted
            return
        }
        if (!wasMinimized && current.entry.entry.kind == MediaKind.EPISODE) {
            if (nextEpisodePreloadJob?.isActive == true && nextEpisodePreloadSessionId == current.sessionId) {
                continueAfterPreloadSessionId = current.sessionId
                return
            }
        }
        // Carries the same `previous` forward (not just `catalog`) so Back
        // after auto-playing into a second, third, ... episode/track still
        // returns to the screen the user actually started browsing from,
        // not somewhere reset to the flat catalog. keepMinimized preserves
        // "still in the background" across the track change instead of
        // popping the full screen back up just because playback advanced.
        playEntry(
            next,
            catalog,
            previousScreen = current.previous,
            keepMinimized = wasMinimized,
            replaceSession = current,
            startPositionSecsOverride = if (current.entry.entry.kind == MediaKind.TRACK) 0.0 else null,
            continueMusicQueueId = current.musicQueueId,
        )
    }

    /**
     * ExoPlayer auto-advanced the hoisted music playlist to the track that
     * [preloadNextTrack] appended — same promotion [playNext] does, but
     * driven by the gapless transition rather than a Skip press or an ENDED
     * callback, so a song ending never routes through the loading screen
     * (#160). A no-op if the queued item is not what's actually current now
     * (a race with Skip / shuffle toggle) — [onTrackPlaybackEnded] / the
     * next [playNext] recover.
     */
    fun onMusicPlaylistAdvanced(advancedToUrl: String?) {
        val current = activePlayerSession() ?: return
        if (current.entry.entry.kind != MediaKind.TRACK) return
        val preloaded = current.preloadedNext ?: return
        if (advancedToUrl != null && advancedToUrl != preloaded.url) return
        playNext()
    }

    private fun PreparedEpisodePlayback.toPlayerState(previous: UiState, musicQueueId: String? = null) = UiState.Player(
        url = url,
        title = title,
        playbackMode = playbackMode,
        fingerprint = fingerprint,
        resumePositionSecs = resumePositionSecs,
        positionOffsetSecs = positionOffsetSecs,
        maxBitrate = maxBitrate,
        mediaDurationSecs = mediaDurationSecs,
        entry = entry,
        nextEntry = nextEntry,
        previous = previous,
        serverId = serverId,
        sessionId = sessionId,
        subtitles = subtitles,
        lyrics = lyrics,
        musicQueueId = musicQueueId,
        onHomeNetwork = onHomeNetwork,
        recommendations = previous.embeddedCatalog()?.entries
            ?.let { pauseRecommendations(entry, it) }
            .orEmpty(),
    )

    /**
     * Seeks media to an absolute position in the original asset. Direct play
     * is handled inside ExoPlayer; this path is used when a progressively
     * generated HLS playlist (video or music) has not reached the requested
     * position yet. A fresh authenticated HLS session starts ffmpeg at the
     * requested point, so the seek is not limited by the current buffer.
     */
    /** Re-negotiates the stream at [positionSecs] (a seek outside the HLS
     * window). [startPaused] reopens it on the pause screen when the viewer
     * was paused: seeking never resumes playback, only Resume does. */
    fun seekPlayback(positionSecs: Double, startPaused: Boolean = false) {
        val current = _state.value as? UiState.Player ?: return
        val catalog = current.previous.embeddedCatalog() ?: return
        val duration = current.mediaDurationSecs?.takeIf { it.isFinite() && it > 0.0 }
        val target = if (duration == null) {
            positionSecs.coerceAtLeast(0.0)
        } else {
            positionSecs.coerceIn(0.0, (duration - 0.5).coerceAtLeast(0.0))
        }
        playEntry(
            current.entry,
            catalog,
            previousScreen = current.previous,
            replaceSession = current,
            startPositionSecsOverride = target,
            startPaused = startPaused,
        )
    }

    /** Debug-UAT hook: exercise the real seek/re-negotiation path close enough to the end for completion UI to occur promptly. */
    fun seekPlaybackNearEndForUat() {
        if (!testingModeAvailable || _testingMode.value == null) return
        val duration = (activePlayerSession()?.mediaDurationSecs ?: return).takeIf { it.isFinite() && it > 4.0 } ?: return
        seekPlayback(duration - 3.0)
    }

    /**
     * Debug-UAT resilience hook. It closes the actual catalog transports,
     * republishes the dashboard transition, then performs the same real
     * catalog open/refresh used after a normal reconnect. It never stops or
     * mutates the server and is ignored outside an active debug test mode.
     */
    fun dropAndRecoverTransportForUat() {
        if (!testingModeAvailable || _testingMode.value == null) return
        val current = _state.value
        val catalog = when (current) {
            is UiState.Player -> current.previous.embeddedCatalog()
            else -> current.embeddedCatalog()
        } ?: return
        viewModelScope.launch {
            if (current is UiState.Player && !current.sessionReleased) {
                runCatching { releasePlaybackSessionNow(catalog, current.serverId, current.sessionId) }
            }
            catalog.devices.forEach { catalogSession.disconnect(it.deviceId) }
            val dashboard = UiState.Dashboard(catalog.dashboardDevices)
            _state.value = dashboard
            openCatalog(dashboard)
            val deadline = SystemClock.elapsedRealtime() + CATALOG_LOAD_TIMEOUT_MS + 5_000
            while (SystemClock.elapsedRealtime() < deadline) {
                val recovered = _state.value as? UiState.Catalog
                if (recovered != null && !recovered.loading && recovered.entries.isNotEmpty()) {
                    _transportRecoveryGeneration.value += 1
                    return@launch
                }
                delay(100)
            }
        }
    }

    /** Whichever [UiState.Player] is actually live right now — the full screen's own state, or a session still playing in the background after [minimizePlayback]. At most one is ever non-null. */
    private fun activePlayerSession(): UiState.Player? = (_state.value as? UiState.Player) ?: _minimizedPlayer.value

    /** Called when a track ends (see the hoisted player in [app.swarm.tv.app.MainActivity]'s `SwarmApp`), but not while it is paused or another app has the sound, because the next track starts by itself (#691) — advances to [UiState.Player.nextEntry] if there is one, same as pressing "Play now" would on the episode Continue prompt, but immediate and with no prompt (an unbroken "keep playing" queue is the expected music-player behavior, not a per-track confirmation). Does nothing when there's no next track, same as this app's existing end-of-content behavior for episodes: the player just sits at the ended state until the user backs out. */
    fun onTrackPlaybackEnded() {
        val current = activePlayerSession() ?: return
        if (current.nextEntry != null) {
            playNext()
        } else {
            current.previous.embeddedCatalog()?.let {
                releasePlaybackSession(it, current.serverId, current.sessionId)
            }
        }
    }

    /**
     * Music only — movies/episodes have no shuffle concept and never call
     * this. Cycles OFF -> shuffle album -> shuffle all songs -> OFF and, if
     * a track is currently active (full-screen or minimized), immediately
     * recomputes its `nextEntry` under the new mode so the "what's up next"
     * the UI reflects updates right away rather than only on the *next*
     * track change. Any track already buffered ahead under the old mode is
     * dropped so the change takes effect on the very next transition.
     */
    fun toggleShuffle() {
        _shuffleMode.value = _shuffleMode.value.next()
        recomputeActiveTrackSuccessor()
    }

    /**
     * Music only — the repeat button. Cycles OFF -> repeat song -> repeat
     * album -> OFF. Repeat-song loops the current stream in the hoisted
     * player itself (see [app.swarm.tv.app.MainActivity]); repeat-album is
     * expressed through [CatalogGrouping.nextTrack]/[CatalogGrouping.previousTrack]
     * wrapping inside the current album, so like [toggleShuffle] this
     * recomputes the active track's `nextEntry` and drops any track already
     * buffered ahead under the old mode.
     */
    fun toggleRepeat() {
        _repeatMode.value = _repeatMode.value.next()
        recomputeActiveTrackSuccessor()
    }

    /**
     * Re-derives the active music session's `nextEntry` under the current
     * [_shuffleMode]/[_repeatMode] and releases any preloaded successor
     * negotiated under the previous settings, so a shuffle/repeat change
     * takes effect on the very next transition instead of only after the
     * one already queued.
     */
    private fun recomputeActiveTrackSuccessor() {
        val current = activePlayerSession() ?: return
        if (current.entry.entry.kind != MediaKind.TRACK) return
        val catalog = current.previous.embeddedCatalog() ?: return
        val next = CatalogGrouping.nextTrack(
            current.entry,
            CatalogGrouping.groupTracksByArtistAlbum(
                playbackQueueEntries(current.previous, catalog.entries, MediaKind.TRACK),
            ),
            _shuffleMode.value,
            _repeatMode.value,
        )
        current.preloadedNext?.let { prepared ->
            releasePlaybackSession(catalog, prepared.serverId, prepared.sessionId)
        }
        val updated = current.copy(nextEntry = next, preloadedNext = null)
        if (_minimizedPlayer.value != null) _minimizedPlayer.value = updated else _state.value = updated
    }

    /**
     * Music "previous" — plays the track before the active one
     * ([CatalogGrouping.previousTrack]); a no-op if there is nothing
     * before it. The "restart the current song instead when more than a
     * few seconds in" rule lives on [app.swarm.tv.app.ui.screens.MusicPlayerScreen],
     * which seeks the hoisted player to zero without involving the
     * ViewModel. Unlike [playNext] there is no preloaded predecessor, so
     * this always renegotiates a fresh stream.
     */
    fun playPrevious() {
        val current = activePlayerSession() ?: return
        if (current.entry.entry.kind != MediaKind.TRACK) return
        val catalog = current.previous.embeddedCatalog() ?: return
        val previous = CatalogGrouping.previousTrack(
            current.entry,
            CatalogGrouping.groupTracksByArtistAlbum(
                playbackQueueEntries(current.previous, catalog.entries, MediaKind.TRACK),
            ),
            _repeatMode.value,
        ) ?: return
        playEntry(
            previous,
            catalog,
            previousScreen = current.previous,
            keepMinimized = _minimizedPlayer.value != null,
            replaceSession = current,
            startPositionSecsOverride = 0.0,
            continueMusicQueueId = current.musicQueueId,
        )
    }

    /**
     * "Minimize to tray": leaves the full music player screen for whatever
     * screen it was opened from (same navigation [stopPlayback] would land
     * on), but — unlike [stopPlayback] — keeps the session alive in
     * [minimizedPlayer] instead of releasing it, so the hoisted player in
     * `SwarmApp` keeps playing in the background while the user browses.
     * No-op for anything that isn't a track — movies/episodes have no
     * minimize button in the first place, but this guards the ViewModel
     * method too rather than trusting the UI alone.
     */
    fun minimizePlayback() {
        val current = _state.value
        if (current !is UiState.Player || current.entry.entry.kind != MediaKind.TRACK) return
        _minimizedPlayer.value = current
        _state.value = current.previous
    }

    /** Re-enters the full music player screen for whatever's playing in the background — same session, same ExoPlayer instance (keyed on sessionId in `SwarmApp`), no re-negotiation. */
    fun restoreMinimizedPlayback() {
        val minimized = _minimizedPlayer.value ?: return
        _minimizedPlayer.value = null
        _state.value = minimized
    }

    /** Stops a minimized session entirely (the mini-bar's own stop control) without returning to the full player screen first. */
    fun stopMinimizedPlayback() {
        val minimized = _minimizedPlayer.value ?: return
        _minimizedPlayer.value = null
        minimized.previous.embeddedCatalog()?.let { catalog ->
            releasePlaybackSession(catalog, minimized.serverId, minimized.sessionId)
            minimized.preloadedNext?.let { prepared ->
                releasePlaybackSession(catalog, prepared.serverId, prepared.sessionId)
            }
        }
    }

    /** Best-effort, fire-and-forget release of a just-finished player's server-side bandwidth reservation — see [CatalogSession.stopPlayback]. */
    private fun releasePlaybackSession(catalog: UiState.Catalog, serverId: String, sessionId: String) {
        viewModelScope.launch {
            runCatching {
                releasePlaybackSessionNow(catalog, serverId, sessionId)
            }.onFailure { Log.w(logTag, "failed to release playback session $sessionId", it) }
        }
    }

    /** Awaitable counterpart used when replacing one session with another; the new `/play` must not race the old `/stop`. */
    private suspend fun releasePlaybackSessionNow(catalog: UiState.Catalog, serverId: String, sessionId: String) {
        val device = catalog.devices.find { it.deviceId == serverId }?.let(::withPreferredLanRoute) ?: return
        withContext(Dispatchers.IO) {
            catalogSession.stopPlayback(device, sessionId, clientCertificate, clientKey)
        }
        _lastReleasedPlaybackSession.value = sessionId
    }

    /**
     * Best-effort, fire-and-forget report of a client-observed error back to
     * [device] — see [CatalogSession.reportError]'s doc comment for why
     * failures here are swallowed rather than surfaced. Reports the error to
     * the specific server the failure is about (rather than every reachable
     * server) since that's the one whose swarm page a human would actually
     * be looking at to triage it.
     */
    private fun reportClientError(
        device: SwarmDevice,
        message: String,
        entry: MergedEntry? = null,
        context: String? = null,
    ) {
        val id = deviceId ?: return
        val name = deviceName ?: "Fire TV"
        val occurredAtMs = System.currentTimeMillis()
        val stateSnapshot = _state.value
        val catalogSnapshot = stateSnapshot.heldCatalog()
        val connectionMode = if (localSession) "lan" else "swarm"
        val clientCertFingerprint = certFingerprint
        val swarmIdSnapshot = rosterServers.firstOrNull { it.device.deviceId == device.deviceId }?.swarmIds?.firstOrNull()
        // The report goes to one server, which is told about its own copy and
        // not about the user's other servers.
        val ownEntry = entry?.let {
            it.copy(sources = listOf(device.deviceId), entry = it.copyOn(device.deviceId), copies = emptyMap())
        }
        val pendingReportCount = pendingClientErrors.size
        val kidModeEnabled = _kidModeSettings.value != null
        val shuffleMode = _shuffleMode.value
        val minimizedTitle = _minimizedPlayer.value?.title
        val previewEntryKey = _browsePreview.value?.entryKey
        viewModelScope.launch {
            val runtimeDiagnostics = withContext(Dispatchers.IO) {
                runCatching(problemReportDiagnostics::collect)
                    .getOrElse { "Client runtime\ndiagnostics=unavailable (${it.javaClass.simpleName})" }
            }
            val report = ClientErrorReport(
                deviceId = id,
                deviceName = name,
                entryKey = ownEntry?.entry?.entryKey,
                assetTitle = entry?.entry?.displayTitle(),
                kind = entry?.entry?.kind?.name?.lowercase(),
                message = message,
                context = buildClientErrorContext(
                    entry = ownEntry,
                    device = device,
                    screen = stateSnapshot.javaClass.simpleName,
                    connectionMode = connectionMode,
                    clientDeviceId = id,
                    clientMachineId = machineId,
                    clientCertFingerprint = clientCertFingerprint,
                    swarmId = swarmIdSnapshot,
                    catalogEntryCount = catalogSnapshot?.entries?.size ?: 0,
                    catalogServerCount = catalogSnapshot?.devices?.size ?: 0,
                    unreachableServerIds = catalogSnapshot?.unreachable.orEmpty()
                        .map(SwarmDevice::deviceId)
                        .filter { it == device.deviceId },
                    playbackError = catalogSnapshot?.playbackError,
                    pendingReportCount = pendingReportCount,
                    kidModeEnabled = kidModeEnabled,
                    shuffleMode = shuffleMode.name.lowercase(),
                    minimizedTitle = minimizedTitle,
                    previewEntryKey = previewEntryKey,
                    errorDetails = context,
                    runtimeDiagnostics = runtimeDiagnostics,
                ),
                occurredAtMs = occurredAtMs,
            )
            val sent = runCatching {
                withContext(Dispatchers.IO) {
                    catalogSession.reportError(device, report, clientCertificate, clientKey)
                }
            }.onFailure { Log.w(logTag, "failed to report client error to ${device.deviceId}", it) }
                .getOrDefault(false)
            if (!sent) {
                pendingClientErrors += PendingClientError(device, report)
                while (pendingClientErrors.size > 20) pendingClientErrors.removeAt(0)
                Log.w(logTag, "queued client error for retry to ${device.deviceId}")
            }
        }
    }

    private fun flushPendingClientErrors() {
        if (pendingClientErrors.isEmpty()) return
        val pending = pendingClientErrors.toList()
        pendingClientErrors.clear()
        viewModelScope.launch {
            for (item in pending) {
                val sent = withContext(Dispatchers.IO) {
                    catalogSession.reportError(item.device, item.report, clientCertificate, clientKey)
                }
                if (!sent) pendingClientErrors += item
            }
            while (pendingClientErrors.size > 20) pendingClientErrors.removeAt(0)
        }
    }

    /** Polls reachable media servers after a successful connection. Room's
     * insert-ignore result is the one-time-popup gate across app restarts. */
    private suspend fun syncResolutionNotifications(devices: List<SwarmDevice>) {
        val clientId = deviceId ?: return
        for (server in devices.filter { it.deviceType != DeviceType.CLIENT }) {
            notificationServers[server.deviceId] = server
            val remote = withContext(Dispatchers.IO) {
                catalogSession.resolutionNotifications(server, clientId, clientCertificate, clientKey)
            }
            for (notification in remote) {
                if (clientNotificationStore.add(normalizeFingerprint(server.certFingerprint), server.deviceId, server.name, notification)) {
                    val subject = notification.assetTitle?.let { "“$it”" } ?: "Your reported problem"
                    val detail = notification.comments?.takeIf { it.isNotBlank() }
                    notify(
                        if (detail == null) "$subject was resolved." else "$subject was resolved: $detail",
                        ClientNotificationKind.SUCCESS,
                    )
                }
            }
        }
    }

    /**
     * Resolution notifications are otherwise only synced on a fresh LAN
     * connection or a full catalog refresh — neither of which necessarily
     * happens again during a long session, so a resolution that lands after
     * the user is already connected can go unnoticed until one of those
     * happens to recur. Let opening the Notifications tab itself ask each
     * already-known server directly, using the same servers
     * syncResolutionNotifications has already discovered.
     */
    fun refreshResolutionNotifications() {
        viewModelScope.launch {
            syncResolutionNotifications(notificationServers.values.toList())
        }
    }

    fun dismissResolvedProblem(notification: ResolvedProblemNotification) {
        viewModelScope.launch {
            clientNotificationStore.dismiss(notification.key)
            val clientId = deviceId ?: return@launch
            val server = notificationServers[notification.serverId] ?: return@launch
            withContext(Dispatchers.IO) {
                catalogSession.dismissResolutionNotification(
                    server,
                    clientId,
                    notification.remoteId,
                    clientCertificate,
                    clientKey,
                )
            }
        }
    }

    private fun catalogFailureContext(device: SwarmDevice, serverCount: Int, phase: String): String {
        val route = device.metadata["connection_route"] ?: if (device.metadata.containsKey("peer_addr")) "direct" else "unknown"
        return "phase=$phase; route=$route; server_count=$serverCount; peer_addr=${device.metadata["peer_addr"] ?: "unknown"}"
    }

    /**
     * The actual negotiation, shared by [play] and [playNext]. A failed
     * negotiation always surfaces on the top-level [catalog] screen (same
     * recovery behavior this had before hierarchical browsing existed,
     * just now reachable from more places that navigate through it) —
     * pressing play three levels deep in Artist/Album/Episode browsing and
     * having it fail will visibly return to the flat catalog with an error
     * shown, rather than staying on the nested screen. A known rough edge,
     * not a silent one: acceptable for now since it can't lose any state
     * (browsing this deep is cheap to redo) and matches this codebase's
     * existing single-error-surface convention rather than adding
     * per-screen error UI to every new detail/list screen. [previousScreen]
     * is what a *successful* negotiation's Back button returns to instead —
     * see [UiState.Player.previous].
     */
    private fun playEntry(
        entry: MergedEntry,
        catalog: UiState.Catalog,
        previousScreen: UiState,
        keepMinimized: Boolean = false,
        replaceSession: UiState.Player? = null,
        startPositionSecsOverride: Double? = null,
        startPaused: Boolean = false,
        continueMusicQueueId: String? = null,
    ) {
        // ExoPlayer can report ENDED more than once around teardown, and a
        // remote button can repeat. Until negotiation commits a new Player
        // state, both callbacks otherwise see the same old `nextEntry` and
        // reserve duplicate transcode sessions for it.
        if (playbackNegotiationJob?.isActive == true) return
        if (kidModeHides(entry)) {
            notify(KID_MODE_BLOCKED_MESSAGE, ClientNotificationKind.WARNING)
            return
        }
        val requestGeneration = ++playbackRequestGeneration
        preparingResumeRequested = false
        holdPlaybackRequested = false
        if (replaceSession != null) {
            pendingPlaybackReplacement = PendingPlaybackReplacement(requestGeneration, replaceSession)
            // Drop the client-side reader before doing any network cleanup.
            // For a full-screen player, the black video surface and buffering
            // toast occupy the brief handoff; for a minimized player, removing
            // the mini-session disposes the same hoisted ExoPlayer immediately.
            // No old song continues while `/stop` reconnects or the next
            // `/play` is negotiated.
            if ((_state.value as? UiState.Player)?.sessionId == replaceSession.sessionId) {
                // MainActivity reports buffering the instant this black
                // surface appears. Stamp now so a previous title that has
                // already played past the 10s window cannot toast this
                // asset's first fill (#357).
                activePlaybackSessionStartedAtMs = SystemClock.elapsedRealtime()
                _state.value = UiState.PlaybackLoading
            }
            if (_minimizedPlayer.value?.sessionId == replaceSession.sessionId) {
                _minimizedPlayer.value = null
            }
        } else if (!keepMinimized) {
            // A fresh play with nothing to hand off from: cover the frozen
            // browse screen right away so the tap registers instantly, rather
            // than leaving the user on an unresponsive catalog for the whole
            // negotiation-plus-buffer wait (#122).
            (_state.value as? UiState.PreparingPlayback)?.prepared?.let(::releaseHeldPlayback)
            _state.value = UiState.PreparingPlayback(
                entry = entry,
                title = entry.entry.displayTitle(),
                artworkUrl = backdropUrl(entry) ?: fullArtworkUrl(entry),
                previous = previousScreen,
                startPaused = startPaused,
            )
        }
        val fingerprint = entry.entry.fingerprint
        // Picked from a saved library before the connection behind it was ready.
        val connecting = startupConnection?.takeUnless { it.isCompleted }
        playbackNegotiationJob = viewModelScope.launch {
            // stopBrowsePreview() has already withdrawn the enhancement.
            // Never wait for its blocking network negotiation or best-effort
            // release before beginning user-requested playback; the server
            // preempts any remaining preview reservation for this request.
            if (requestGeneration != playbackRequestGeneration) return@launch
            if (replaceSession?.preloadedNext != null) {
                runCatching {
                    releasePlaybackSessionNow(
                        catalog,
                        replaceSession.preloadedNext.serverId,
                        replaceSession.preloadedNext.sessionId,
                    )
                }.onFailure {
                    Log.w(logTag, "failed to release unused next-episode preload ${replaceSession.preloadedNext.sessionId}", it)
                }
            }
            if (replaceSession != null && !replaceSession.sessionReleased) {
                runCatching {
                    releasePlaybackSessionNow(
                        catalog,
                        replaceSession.serverId,
                        replaceSession.sessionId,
                    )
                }.onFailure {
                    Log.w(logTag, "failed to release playback session ${replaceSession.sessionId}", it)
                }
            }
            if (requestGeneration != playbackRequestGeneration) return@launch
            val resumePositionSecs = startPositionSecsOverride
                ?: watchStateStore.getForEntry(entry.entry)?.takeUnless { it.watched }?.positionSecs
                ?: 0.0
            val (device, selection) = runCatching {
                try {
                    prepareFromAnyServer(entry, catalog, resumePositionSecs.toLong())
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    if (connecting == null) throw error
                    connecting.join()
                    val devices = effectiveCatalogDevices(knownDevices())
                    prepareFromAnyServer(entry, catalog.copy(devices = devices), resumePositionSecs.toLong())
                }
            }.getOrElse { error ->
                if (requestGeneration != playbackRequestGeneration) return@launch
                // Holds any live data that arrived meanwhile.
                val latest = libraryBehindRequest(requestGeneration) ?: catalog
                if (pendingPlaybackReplacement?.requestGeneration == requestGeneration) {
                    pendingPlaybackReplacement = null
                }
                Log.e(logTag, "playback negotiation failed", error)
                val message = (error as? IllegalStateException)?.message ?: PLAYBACK_FAILED_MESSAGE
                _state.value = latest.copy(playbackError = message)
                notify(message, ClientNotificationKind.ERROR)
                sourcesFor(entry, catalog).firstOrNull()?.let { device ->
                    reportClientError(
                        device = device,
                        message = error.message ?: message,
                        entry = entry,
                    )
                }
                return@launch
            }
            val serverId = device.deviceId
            if (requestGeneration != playbackRequestGeneration) {
                runCatching {
                    releasePlaybackSessionNow(catalog, serverId, selection.sessionId)
                }.onFailure {
                    Log.w(logTag, "failed to release backgrounded playback session ${selection.sessionId}", it)
                }
                return@launch
            }
            val isHls = selection.mode == PlaybackMode.HLS
            // Both of these group and sort the playback queue. Keep them off
            // the main thread so the browse→player hand-off doesn't stutter
            // on a large library right as the screen swaps in (#122).
            val (nextEntry, recommendations) = withContext(Dispatchers.Default) {
                nextInQueue(entry, previousScreen, catalog.entries) to pauseRecommendations(entry, catalog.entries)
            }
            var ready = UiState.Player(
                url = selection.url,
                title = entry.entry.displayTitle(),
                playbackMode = selection.mode,
                fingerprint = fingerprint,
                resumePositionSecs = if (isHls) 0.0 else resumePositionSecs,
                positionOffsetSecs = if (isHls) resumePositionSecs else 0.0,
                maxBitrate = selection.maxBitrate,
                mediaDurationSecs = entry.entry.durationSecs,
                entry = entry,
                nextEntry = nextEntry,
                previous = previousScreen,
                serverId = serverId,
                sessionId = selection.sessionId,
                lyrics = selection.lyrics,
                subtitles = selection.subtitles,
                onHomeNetwork = selection.onHomeNetwork,
                recommendations = recommendations,
                musicQueueId = if (entry.entry.kind == MediaKind.TRACK) {
                    continueMusicQueueId ?: UUID.randomUUID().toString()
                } else {
                    null
                },
            )
            // Live data may have arrived since this was picked.
            var library = catalog
            while (true) {
                val latest = libraryBehindRequest(requestGeneration)?.takeIf { it !== library } ?: break
                ready = withContext(Dispatchers.Default) { replaceEmbeddedCatalog(ready, latest) as UiState.Player }
                library = latest
            }
            if (kidModeHides(entry)) {
                if (pendingPlaybackReplacement?.requestGeneration == requestGeneration) pendingPlaybackReplacement = null
                releasePlaybackSession(library, serverId, selection.sessionId)
                when (val waiting = _state.value) {
                    is UiState.PreparingPlayback -> _state.value = waiting.previous
                    is UiState.PlaybackLoading -> _state.value = ready.previous
                    else -> Unit
                }
                notify(KID_MODE_BLOCKED_MESSAGE, ClientNotificationKind.WARNING)
                return@launch
            }
            // A stale error only ever lives on a flat Catalog screen (the
            // only state playbackError is ever set on — see this
            // function's own failure branch above) — clear it there so it
            // doesn't reappear on Back after a *successful* play; nothing
            // to clear on the other, richer previousScreen types.
            val origin = ready.previous
            val cleanedPrevious = if (origin is UiState.Catalog) origin.copy(playbackError = null) else origin
            // Remember the track's album so Back from the music player
            // returns focus to its track list (#160).
            val resolvedPrevious = if (entry.entry.kind == MediaKind.TRACK && cleanedPrevious is UiState.ArtistAlbums) {
                cleanedPrevious.copy(initialAlbum = entry.entry.album ?: cleanedPrevious.initialAlbum)
            } else if (entry.entry.kind == MediaKind.EPISODE && cleanedPrevious is UiState.ShowSeasons) {
                // Same for shows: Back (or the pause screen's Seasons button)
                // lands on the episode that was playing, including one reached
                // by autoplay into the next season.
                cleanedPrevious.copy(
                    selectedSeason = cleanedPrevious.show.seasons.firstOrNull { season ->
                        season.episodes.any { it.fingerprint == fingerprint }
                    } ?: cleanedPrevious.selectedSeason,
                    focusEpisodeFingerprint = fingerprint,
                )
            } else {
                cleanedPrevious
            }
            val playerState = ready.copy(
                previous = resolvedPrevious,
                // A Resume press on the PreparingPlayback cover cancels the
                // "open paused" behavior so the stream just starts (#122).
                startPaused = startPaused && !preparingResumeRequested || holdPlaybackRequested,
            )
            // keepMinimized: an autoplay-to-next-track that started while
            // the mini-bar (not the full screen) was showing stays in the
            // background instead of popping the full player back up just
            // because the track changed underneath it — see [playNext].
            val preparingCover = _state.value as? UiState.PreparingPlayback
            when {
                keepMinimized -> {
                    activePlaybackSessionStartedAtMs = SystemClock.elapsedRealtime()
                    _minimizedPlayer.value = playerState
                }
                // "Continue Watching": the session is ready, but the viewer
                // hasn't pressed Resume yet. Park it behind the cover they are
                // already looking at instead of swapping in a second,
                // identical pause screen on a timer (#211). Do not start the
                // buffering-toast clock here — the asset has not been
                // initially played until Resume (#357).
                playerState.startPaused && preparingCover != null ->
                    _state.value = preparingCover.copy(prepared = playerState)
                else -> {
                    activePlaybackSessionStartedAtMs = SystemClock.elapsedRealtime()
                    _state.value = playerState
                }
            }
            if (pendingPlaybackReplacement?.requestGeneration == requestGeneration) pendingPlaybackReplacement = null
        }
        trackPendingPlayback(playbackNegotiationJob)
    }

    /** The episode or track that follows [entry] among [entries], within what [origin] covers. */
    private fun nextInQueue(entry: MergedEntry, origin: UiState, entries: List<MergedEntry>): MergedEntry? {
        val queue = playbackQueueEntries(origin, entries, entry.entry.kind)
        return when (entry.entry.kind) {
            MediaKind.EPISODE -> CatalogGrouping.nextEpisode(entry, CatalogGrouping.groupEpisodesByShowSeason(queue))
            MediaKind.TRACK -> CatalogGrouping.nextTrack(
                entry, CatalogGrouping.groupTracksByArtistAlbum(queue), _shuffleMode.value, _repeatMode.value,
            )
            MediaKind.MOVIE -> null
        }
    }

    private fun trackPendingPlayback(job: Job?) {
        _playbackPending.value = true
        job?.invokeOnCompletion {
            _playbackPending.value =
                playbackNegotiationJob?.isActive == true || browsePreviewWorker?.isActive == true
        }
    }

    /**
     * Reports an ExoPlayer runtime failure (network drop mid-playback, a
     * codec/decoder error, and the like) that happened *after* negotiation
     * already succeeded — distinct from [playEntry]'s own failure branch,
     * which only ever covers the "couldn't even start" case. [PlayerScreen]
     * calls this from its `Player.Listener.onPlayerError`; a no-op if the
     * current screen isn't actually a [UiState.Player] by the time it fires
     * (can race a fast Back-press) or its originating server can no longer
     * be resolved. The viewer gets a plain sentence; [message] and [context]
     * are for whoever looks at the server's client errors.
     */
    fun reportPlaybackRuntimeError(message: String, context: String? = null) {
        val current = _state.value
        if (current !is UiState.Player) return
        notify(PLAYBACK_FAILED_MESSAGE, ClientNotificationKind.ERROR)
        val device = current.previous.embeddedCatalog()?.devices?.find { it.deviceId == current.serverId } ?: return
        reportClientError(
            device = device,
            message = message,
            entry = current.entry,
            context = context,
        )
    }

    /**
     * What to play again after SWARM's process is restarted to get rid of a
     * player that froze. If it froze again soon after the last restart, the
     * title opens paused, so SWARM cannot keep restarting by itself.
     */
    internal fun restartFrozenPlayback(entry: MergedEntry, positionSecs: Double, startPaused: Boolean): ResumeAfterRestart? {
        if (restartingForFrozenPlayer) return null
        restartingForFrozenPlayer = true
        val again = resumeAfterRestart != null &&
            SystemClock.elapsedRealtime() - openedAtMs < FROZEN_AGAIN_WINDOW_MS
        return ResumeAfterRestart(
            fingerprint = entry.fingerprint,
            positionSecs = positionSecs,
            startPaused = startPaused || again,
            frozenAt = FrozenPlayers.frozenAt,
        )
    }

    /** Carries on with what was playing before SWARM restarted, once its library is on screen. */
    private suspend fun resumeWhenLibraryOpens(resume: ResumeAfterRestart) {
        val catalog = withTimeoutOrNull(RESUME_AFTER_RESTART_TIMEOUT_MS) {
            state.filterIsInstance<UiState.Catalog>().first { it.entries.isNotEmpty() }
        } ?: return
        val entry = catalog.entries.find { it.fingerprint == resume.fingerprint } ?: return
        sourcesFor(entry, catalog).firstOrNull()?.let { device ->
            reportClientError(
                device = device,
                message = "The player froze, so SWARM restarted",
                entry = entry,
                context = "position_secs=${resume.positionSecs}; frozen_at=${resume.frozenAt}",
            )
        }
        notify("Playback got stuck, so SWARM restarted it.", ClientNotificationKind.WARNING)
        playEntry(
            entry,
            catalog,
            previousScreen = catalog,
            startPositionSecsOverride = resume.positionSecs,
            startPaused = resume.startPaused,
        )
    }

    /** A recoverable media-load failure: the player keeps its current buffer
     * and retries forever, so this path only informs the viewer and records
     * diagnostics. [sessionId] rejects late callbacks after Back/cancel or a
     * successful replacement session. */
    fun reportServerOffline(sessionId: String, context: String? = null) {
        val current = activePlayerSession()?.takeIf { it.sessionId == sessionId } ?: return
        playbackConnectionTracker.markOffline(current.serverId, current.sessionId)
        val message = "server has gone offline"
        notify(message, ClientNotificationKind.ERROR)
        val device = current.previous.embeddedCatalog()?.devices?.find { it.deviceId == current.serverId } ?: return
        reportClientError(
            device = device,
            message = message,
            entry = current.entry,
            context = context,
        )
    }

    /** The catalog transport invokes this only after replacing a connection
     * it previously evicted as failed. Restrict the toast to the server that
     * owns active playback so background artwork/catalog recovery stays
     * silent. */
    private fun reportServerReconnected(serverId: String) {
        val active = activePlayerSession()
        if (playbackConnectionTracker.markRestored(serverId, active?.serverId, active?.sessionId)) {
            notify("server has reconnected", ClientNotificationKind.SUCCESS)
        }
    }

    /** Keeps transient playback waits on the shared toast surface instead of
     * covering the video with a separate loading screen. Silent for the first
     * [INITIAL_BUFFERING_NOTIFICATION_SUPPRESSION_MS] of a session — buffering
     * while the initial stream fills is normal and not worth surfacing (#357). */
    fun reportPlaybackBuffering() {
        if (_state.value !is UiState.Player && _state.value != UiState.PlaybackLoading) return
        val sinceSessionStart = SystemClock.elapsedRealtime() - activePlaybackSessionStartedAtMs
        if (sinceSessionStart < INITIAL_BUFFERING_NOTIFICATION_SUPPRESSION_MS) return
        notify("Buffering", ClientNotificationKind.WARNING)
    }

    /** Records an adaptive downgrade for diagnostics only. Quality changes in
     * either direction stay silent during playback: the only playback toast
     * is [reportPlaybackBuffering]'s "Buffering", which tells the viewer the
     * stream hasn't frozen (#542). */
    fun reportPlaybackQualityReduced() {
        if (_state.value !is UiState.Player) return
        Log.i(logTag, "lowered video bitrate cap to reduce buffering")
    }

    /**
     * Replaces a server-side playback session that expired while Media3 was
     * paused. [sessionId] rejects a late callback from an already-disposed
     * player, while [positionSecs] preserves the live playhead rather than
     * falling back to the last position saved before playback began.
     *
     * Applies to both the full player and minimized music: a restarted server
     * loses the old in-memory stream id in either case. This path remains
     * silent for an ordinary idle-expiry 404; an actual outage/reconnect toast
     * is driven by the transport transition tracked above. The 404 is still
     * reported with Media3 context for diagnostics.
     *
     * The new session starts playing by itself, so call this only once
     * playback is wanted, or follow it with [holdPendingPlayback] (see
     * `reopenIfExpired`).
     */
    fun recoverExpiredPlaybackSession(sessionId: String, positionSecs: Double, context: String? = null) {
        val current = activePlayerSession()?.takeIf { it.sessionId == sessionId } ?: return
        val keepMinimized = _minimizedPlayer.value?.sessionId == sessionId
        val catalog = current.previous.embeddedCatalog() ?: return
        catalog.devices.find { it.deviceId == current.serverId }?.let { device ->
            reportClientError(
                device = device,
                message = "Playback session expired after an extended pause; recovering automatically.",
                entry = current.entry,
                context = context,
            )
        }
        playEntry(
            entry = current.entry,
            catalog = catalog,
            previousScreen = current.previous,
            keepMinimized = keepMinimized,
            replaceSession = current,
            startPositionSecsOverride = positionSecs,
        )
    }

    /**
     * Negotiates playback with whichever server can provide [entry]. Servers
     * are independent, so one being off, busy or unable to play it is no
     * reason not to use another that holds the same file. The failure
     * reported is the preferred server's.
     */
    private suspend fun prepareFromAnyServer(
        entry: MergedEntry,
        catalog: UiState.Catalog,
        startPositionSecs: Long,
    ): Pair<SwarmDevice, CatalogSession.PlaybackSelection> {
        var failure: Exception? = null
        for (device in sourcesFor(entry, catalog)) {
            try {
                return device to withContext(Dispatchers.IO) {
                    catalogSession.preparePlayback(
                        device,
                        entry.copyOn(device.deviceId).entryKey,
                        startPositionSecs,
                        clientCertificate,
                        clientKey,
                        capabilities = playbackCapabilities,
                    )
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Log.w(logTag, "${device.deviceId} could not play ${entry.fingerprint}", error)
                if (failure == null) failure = error
            }
        }
        throw failure ?: IllegalStateException("No server this TV uses has that any more.")
    }

    /**
     * User-initiated, from a "Report a problem" picker on an asset detail or
     * pause screen — distinct from [reportPlaybackRuntimeError] (an automatic report
     * ExoPlayer's own error callback fires) in that this fires whether or
     * not anything actually broke visibly: a user might notice wrong
     * artwork, a mislabeled title, or audio out of sync, none of which
     * throws a [androidx.media3.common.PlaybackException]. Lands in the
     * same place either way — the server's swarm page "Client errors"
     * panel — since triage doesn't care which path found the problem.
     */
    fun reportAssetProblem(entry: MergedEntry, category: ProblemReportCategory) {
        val current = _state.value
        // [embeddedCatalog] has no UiState.Player case (see its doc comment),
        // so reporting from the pause screen — the only surface a show can
        // report from, since there is no show detail screen — must unwrap
        // through [UiState.Player.previous] like every other Player-aware
        // call site in this file, or this returns before notify and the
        // report silently never reaches the server.
        val catalogHolder: UiState = if (current is UiState.Player) current.previous else current
        val catalog = catalogHolder.embeddedCatalog() ?: return
        // Whichever server the viewer is seeing it from is the one to tell.
        val shownBy = (current as? UiState.Player)?.serverId ?: entry.primarySource
        val device = catalog.devices.find { it.deviceId == shownBy }
            ?: sourcesFor(entry, catalog).firstOrNull()
            ?: return
        Log.i(logTag, "user reported ${category.label} problem for ${entry.entry.entryKey}")
        reportClientError(
            device = device,
            message = category.reportMessage("Fire TV"),
            entry = entry,
        )
        notify("Problem Report Sent: ${category.label} problem report sent.", ClientNotificationKind.SUCCESS)
    }

    /**
     * Toggles [entry]'s liked state — optimistic: [_likedFingerprints] and
     * [likedEntriesStore] both update immediately (instant heart-icon
     * feedback, no round trip on the critical path), then the toggle fires
     * at one server that holds it, best-effort — see [CatalogSession.toggleLike]'s doc comment for why a
     * dropped request here never needs to revert the local UI.
     */
    fun toggleLike(entry: MergedEntry) {
        val fingerprint = entry.entry.fingerprint
        val liked = fingerprint !in _likedFingerprints.value
        _likedFingerprints.value = if (liked) _likedFingerprints.value + fingerprint else _likedFingerprints.value - fingerprint
        viewModelScope.launch { likedEntriesStore.setLiked(fingerprint, liked) }

        val catalog = _state.value.embeddedCatalog() ?: return
        val device = sourcesFor(entry, catalog).firstOrNull() ?: return
        val id = deviceId ?: return
        val name = deviceName ?: "Fire TV"
        viewModelScope.launch {
            runCatching {
                withContext(Dispatchers.IO) {
                    catalogSession.toggleLike(
                        device,
                        LikeToggle(deviceId = id, deviceName = name, entryKey = entry.copyOn(device.deviceId).entryKey, liked = liked),
                        clientCertificate,
                        clientKey,
                    )
                }
            }.onFailure { Log.w(logTag, "failed to toggle like for ${entry.entry.entryKey}", it) }
        }
    }

    fun toggleMovieWatchlist(entry: MergedEntry) {
        val key = WatchlistKeys.movie(entry)
        val listed = key !in _watchlistKeys.value
        if (listed && _watchStates.value.stateFor(entry.entry)?.watched == true) {
            notify("This movie is already marked watched.", ClientNotificationKind.WARNING)
            return
        }
        setWatchlisted(key, listed)
    }

    fun toggleShowWatchlist(show: ShowGroup) {
        val key = WatchlistKeys.show(show)
        val listed = key !in _watchlistKeys.value
        if (listed && showIsWatched(show, _watchStates.value)) {
            notify("This show is already marked watched.", ClientNotificationKind.WARNING)
            return
        }
        setWatchlisted(key, listed)
    }

    private fun setWatchlisted(key: String, listed: Boolean) {
        _watchlistKeys.value = if (listed) _watchlistKeys.value + key else _watchlistKeys.value - key
        viewModelScope.launch { watchlistStore.setListed(key, listed) }
        notify(if (listed) "Added to Watchlist." else "Removed from Watchlist.", ClientNotificationKind.SUCCESS)
    }

    /** Specials/featurettes do not keep an otherwise-completed show on the Watchlist. */
    private fun showIsWatched(show: ShowGroup, states: Map<String, WatchState>): Boolean {
        val realEpisodes = CatalogGrouping.previewSeasons(show).flatMap { it.episodes }
        return realEpisodes.isNotEmpty() && realEpisodes.all { states.stateFor(it.entry)?.watched == true }
    }

    // --- Kid Mode ---

    /**
     * The fingerprints among [titles] that [rules] block, by what the newest
     * [library] says of them. A press, a wait or a stream can outlast the library
     * it started from, so the copy it holds may still carry an older rating.
     */
    private fun hiddenByKidMode(
        titles: List<MergedEntry>,
        rules: KidModeSettings? = _kidModeSettings.value,
        library: List<MergedEntry> = latestCatalogEntries,
    ): Set<String> {
        if (rules?.enabled != true || titles.isEmpty()) return emptySet()
        val newest = titles.associateByTo(hashMapOf()) { it.fingerprint }
        library.forEach { if (it.fingerprint in newest) newest[it.fingerprint] = it }
        return newest.values.filterNot { kidModeAllows(it, rules) }.mapTo(hashSetOf()) { it.fingerprint }
    }

    /** Every copy of the library with its own titles, less those [rules] block going by the [newest] library. */
    private fun withoutBlocked(
        holders: LibraryHolders,
        rules: KidModeSettings?,
        newest: List<MergedEntry>,
    ): LibraryHolders {
        // Copies of the same titles stay the same list, so that a later change of status needn't regroup them.
        val filtered = IdentityHashMap<List<MergedEntry>, List<MergedEntry>>()
        return holders.map { holder ->
            val library = holder.heldCatalog() ?: return@map holder
            val entries = if (rules?.enabled != true) library.entries else filtered.getOrPut(library.entries) {
                val hidden = hiddenByKidMode(library.entries, rules, newest)
                library.entries.filterNot { it.fingerprint in hidden }
            }
            replaceEmbeddedCatalog(holder, library.copy(entries = entries, restriction = rules))
        }
    }

    private fun kidModeHides(title: MergedEntry): Boolean = kidModeHidesAny(listOf(title))

    private fun kidModeHidesAny(titles: List<MergedEntry>): Boolean = hiddenByKidMode(titles).isNotEmpty()

    /** Ends what is playing, or on its way, once new rules or a library update have made Kid Mode block it. */
    private fun stopWhatKidModeHides() {
        val onScreen = when (val screen = _state.value) {
            is UiState.Player -> screen.entry
            is UiState.PreparingPlayback -> screen.entry
            else -> null
        }
        val music = _minimizedPlayer.value?.entry
        val preview = requestedBrowsePreview
        val following = activePlayerSession()?.preloadedNext
        val hidden = hiddenByKidMode(listOfNotNull(onScreen, music, preview, following?.entry))
        if (hidden.isEmpty()) return

        if (preview?.fingerprint in hidden) stopBrowsePreview()
        if (onScreen?.fingerprint in hidden) {
            // Each does nothing unless its own screen is up.
            stopPlayback()
            cancelPlaybackPreparation()
        }
        if (music?.fingerprint in hidden) stopMinimizedPlayback()
        if (onScreen?.fingerprint in hidden || music?.fingerprint in hidden) {
            notify(KID_MODE_BLOCKED_MESSAGE, ClientNotificationKind.WARNING)
        }

        // What plays on may have had a blocked title buffered to follow it.
        val playing = activePlayerSession() ?: return
        if (following == null || following.entry.fingerprint !in hidden) return
        playing.previous.embeddedCatalog()?.let { releasePlaybackSession(it, following.serverId, following.sessionId) }
        val updated = playing.copy(preloadedNext = null)
        if (_minimizedPlayer.value != null) _minimizedPlayer.value = updated else _state.value = updated
    }

    /** Turns Kid Mode on for the first time (or fully replaces the PIN + rules of an already-on one) — see [AndroidKidModeStore.enable]. Takes effect at once, see [applyKidModeRules]. */
    fun enableKidMode(pin: String, allowedKinds: Set<MediaKind>, allowedGenres: Set<String>?, maxMovieRating: String?, maxTvRating: String?) {
        viewModelScope.launch {
            kidModeStore.enable(pin, allowedKinds, allowedGenres, maxMovieRating, maxTvRating)
            applyKidModeRules()
            notify("Family mode enabled.", ClientNotificationKind.SUCCESS)
        }
    }

    /** Edits the content rules on an already-enabled Kid Mode without touching its PIN — see [AndroidKidModeStore.updateRules]. */
    fun updateKidModeRules(allowedKinds: Set<MediaKind>, allowedGenres: Set<String>?, maxMovieRating: String?, maxTvRating: String?) {
        viewModelScope.launch {
            kidModeStore.updateRules(allowedKinds, allowedGenres, maxMovieRating, maxTvRating)
            applyKidModeRules()
            notify("Family mode settings saved.", ClientNotificationKind.SUCCESS)
        }
    }

    fun disableKidMode() {
        viewModelScope.launch {
            kidModeStore.disable()
            applyKidModeRules()
            notify("Family mode disabled.", ClientNotificationKind.WARNING)
        }
    }

    /**
     * Puts the saved Kid Mode rules into effect, and nothing else does. Settings
     * is on screen when they change, but minimized music, or a stream on its
     * way, can still lead back to a library, so every copy is filtered in the
     * same step and what may no longer play is stopped.
     *
     * Copies are only ever narrowed: titles that looser rules allow again are
     * back the next time the library is opened from the dashboard.
     */
    private suspend fun applyKidModeRules() = catalogApplyLock.withLock {
        // Read here, so that of two changes in a row the later one is what stays.
        val rules = kidModeStore.get()
        if (rules == _kidModeSettings.value) return@withLock
        swapLibraries(rules) { withoutBlocked(it, rules, latestCatalogEntries) }
    }

    // --- Hierarchical browsing: Music (Artist -> Album -> Track) ---

    /** [artists] lets a genre sub-shelf's own "Browse All" tile open this
     * same full grid pre-filtered to just that genre, reusing the one
     * [ArtistShelfScreen]. [title] is the originating shelf name shown at
     * the top of that grid (#353). Null [artists] (the top-level Music
     * row's own tile) falls back to the full catalog. */
    fun openArtistShelf(
        artists: List<ArtistGroup>? = null,
        title: String = BROWSE_ALL_MUSIC_TITLE,
        scopedToGenre: Boolean = false,
    ) {
        val current = _state.value
        if (current !is UiState.Catalog || kidModeHidesAny(artists.orEmpty().flatMap { it.tracks() })) return
        _state.value = UiState.ArtistShelf(
            current,
            artists ?: if (scopedToGenre) artistsForBrowseAll(current.entries, title)
            else CatalogGrouping.groupTracksByArtistAlbum(current.entries),
            title,
            scopedToGenre,
        )
    }

    /** [genreScope] carries the originating genre row's title when the
     * artist card was opened straight off a Music genre row on Catalog,
     * not via that genre's Browse All shelf (#397). Without it, a later
     * catalog delta would rebuild this artist's albums from the whole
     * Music catalog instead of just that genre. */
    fun openArtistAlbums(artist: ArtistGroup, genreScope: String? = null) {
        if (kidModeHidesAny(artist.tracks())) return
        val previous = _state.value
        val (catalog, artists) = when (previous) {
            is UiState.Catalog -> previous to CatalogGrouping.groupTracksByArtistAlbum(previous.entries)
            is UiState.ArtistShelf -> previous.catalog to previous.artists
            else -> return
        }
        val scope = (previous as? UiState.ArtistShelf)?.takeIf { it.scopedToGenre }?.title
            ?: genreScope.takeIf { previous is UiState.Catalog && it?.isNotBlank() == true }
        _state.value = UiState.ArtistAlbums(
            previous = previous,
            catalog = catalog,
            artists = if (previous is UiState.Catalog && scope != null) artistsForBrowseAll(previous.entries, scope) else artists,
            artist = artist,
            genreScope = scope,
        )
    }

    fun backFromArtistShelf() {
        val current = _state.value
        if (current is UiState.ArtistShelf) _state.value = current.catalog
    }

    fun backFromArtistAlbums() {
        val current = _state.value
        if (current is UiState.ArtistAlbums) _state.value = current.previous
    }

    // --- Hierarchical browsing: Movies (flat, just a detail step before play) ---

    fun openMovieDetail(entry: MergedEntry) {
        val current = _state.value
        if (current !is UiState.Catalog && current !is UiState.MovieShelf) return
        if (kidModeHides(entry)) return
        val catalog = current.embeddedCatalog() ?: return
        _state.value = UiState.MovieDetail(current, entry, CatalogGrouping.movieExtras(entry, catalog.entries))
    }

    fun backFromMovieDetail() {
        val current = _state.value
        if (current is UiState.MovieDetail) _state.value = current.previous
    }

    /** [movies] lets a genre sub-shelf's own "Browse All" tile reuse this
     * same full grid pre-filtered to just that genre. [title] is the
     * originating shelf name shown at the top of that grid (#353). */
    fun openMovieShelf(
        movies: List<MergedEntry>? = null,
        title: String = BROWSE_ALL_MOVIES_TITLE,
        scopedToGenre: Boolean = false,
    ) {
        val current = _state.value
        if (current !is UiState.Catalog || kidModeHidesAny(movies.orEmpty())) return
        _state.value = UiState.MovieShelf(
            current,
            movies ?: if (scopedToGenre) moviesForBrowseAll(current.entries, title)
            else CatalogGrouping.movies(current.entries),
            title,
            scopedToGenre,
        )
    }

    fun backFromMovieShelf() {
        val current = _state.value
        if (current is UiState.MovieShelf) _state.value = current.catalog
    }

    // --- Hierarchical browsing: Shows (Show -> Season -> Episode) ---

    /** [shows] lets a genre sub-shelf's own "Browse All" tile reuse this
     * same full grid pre-filtered to just that genre. [title] is the
     * originating shelf name shown at the top of that grid (#353). */
    fun openShowShelf(
        shows: List<ShowGroup>? = null,
        title: String = BROWSE_ALL_SHOWS_TITLE,
        scopedToGenre: Boolean = false,
    ) {
        val current = _state.value
        if (current !is UiState.Catalog || kidModeHidesAny(shows.orEmpty().flatMap { it.episodes() })) return
        _state.value = UiState.ShowShelf(
            current,
            shows ?: if (scopedToGenre) showsForBrowseAll(current.entries, title)
            else CatalogGrouping.browsableShows(current.entries),
            title,
            scopedToGenre,
        )
    }

    /** [genreScope] carries the originating genre row's title when the show
     * card was opened straight off a Shows genre row on Catalog, not via
     * that genre's Browse All shelf (#397). Without it, a later catalog
     * delta would rebuild this show's seasons from the whole Shows catalog
     * instead of just that genre. */
    fun openShowSeasons(show: ShowGroup, genreScope: String? = null) {
        if (kidModeHidesAny(show.episodes())) return
        val previous = _state.value
        val (catalog, shows) = when (previous) {
            is UiState.Catalog -> previous to CatalogGrouping.browsableShows(previous.entries)
            is UiState.ShowShelf -> previous.catalog to previous.shows
            else -> return
        }
        val scope = (previous as? UiState.ShowShelf)?.takeIf { it.scopedToGenre }?.title
            ?: genreScope.takeIf { previous is UiState.Catalog && it?.isNotBlank() == true }
        _state.value = UiState.ShowSeasons(
            previous = previous,
            catalog = catalog,
            shows = if (previous is UiState.Catalog && scope != null) showsForBrowseAll(previous.entries, scope) else shows,
            show = show,
            genreScope = scope,
        )
    }

    fun backFromShowShelf() {
        val current = _state.value
        if (current is UiState.ShowShelf) _state.value = current.catalog
    }

    /** The pause screen's Seasons button: stops playback (the position is
     * saved as on any exit) and opens the paused episode's show on its season
     * with that episode focused. */
    fun showSeasonsFromPause() {
        val current = _state.value as? UiState.Player ?: return
        val target = showSeasonsTarget(current) ?: return
        stopPlayback()
        _state.value = target
    }

    fun backFromShowSeasons() {
        val current = _state.value
        if (current is UiState.ShowSeasons) _state.value = current.previous
    }

    fun selectShowSeason(season: SeasonGroup?) {
        val current = _state.value as? UiState.ShowSeasons ?: return
        _state.value = current.copy(selectedSeason = season)
    }

    /** Called when [PlayerScreen] is disposed; 95% counts as complete so credits do not leave an item in Continue Watching. */
    fun savePlaybackPosition(entry: MergedEntry, positionSecs: Double, durationSecs: Double) {
        val buzz = activePlayerSession()?.takeIf { it.entry.entry.entryKey == entry.entry.entryKey }?.previous as? UiState.Buzz
        val updatedAt = maxOf(System.currentTimeMillis(), lastWatchStateUpdatedAt + 1)
        lastWatchStateUpdatedAt = updatedAt
        val fingerprint = entry.entry.fingerprint
        val saved = WatchState.fromPlayback(
            positionSecs = positionSecs,
            durationSecs = durationSecs,
            updatedAt = updatedAt,
            showTitle = entry.entry.showTitle.takeIf { entry.entry.kind == MediaKind.EPISODE },
            season = entry.entry.season.takeIf { entry.entry.kind == MediaKind.EPISODE },
            episode = entry.entry.episode.takeIf { entry.entry.kind == MediaKind.EPISODE },
        )
        val current = _watchStates.value[fingerprint]
        if (current == null || current.updatedAt <= saved.updatedAt) {
            _watchStates.value = _watchStates.value + (fingerprint to saved)
        }
        viewModelScope.launch {
            watchStateStore.set(fingerprint, saved)
            val persisted = watchStateStore.get(fingerprint) ?: saved
            val latest = _watchStates.value[fingerprint]
            if (latest == null || latest.updatedAt <= persisted.updatedAt) {
                _watchStates.value = _watchStates.value + (fingerprint to persisted)
            }
            val states = _watchStates.value

            if (buzz != null) {
                val response = buzz.response
                val server = buzz.catalog.devices.find { it.deviceId == buzz.serverId }?.let(::withPreferredLanRoute)
                if (response != null && server != null) {
                    runCatching {
                        catalogSession.buzz(
                            server,
                            BuzzRequest(
                                action = "playback_outcome",
                                sessionId = response.sessionId,
                                mediaId = entry.copyOn(buzz.serverId).entryKey,
                                value = if (saved.watched) "completed" else "stopped",
                            ),
                            clientCertificate,
                            clientKey,
                        )
                    }
                }
            }

            if (saved.watched) {
                val completedKey = when (entry.entry.kind) {
                    MediaKind.MOVIE -> WatchlistKeys.movie(entry)
                    MediaKind.EPISODE -> latestCatalogEntries.let { library ->
                        // Grouping the whole library is too slow for the main thread.
                        withContext(Dispatchers.Default) {
                            CatalogGrouping.groupEpisodesByShowSeason(library)
                                .firstOrNull { show -> show.seasons.any { season -> season.episodes.any { it.entry.fingerprint == fingerprint } } }
                                ?.takeIf { showIsWatched(it, states) }
                                ?.let(WatchlistKeys::show)
                        }
                    }
                    MediaKind.TRACK -> null
                }
                if (completedKey != null && completedKey in _watchlistKeys.value) {
                    _watchlistKeys.value = _watchlistKeys.value - completedKey
                    watchlistStore.setListed(completedKey, false)
                }
            }
        }
    }

    /**
     * Back-press while the [UiState.PreparingPlayback] cover is up: abandon
     * the in-flight negotiation and return to the screen the play started
     * from. Cancelling closes the blocking QUIC request in [CatalogSession],
     * allowing the server to terminate any pending transcode reservation
     * immediately rather than waiting for negotiation or an idle timeout.
     */
    fun cancelPlaybackPreparation() {
        val current = _state.value as? UiState.PreparingPlayback ?: return
        playbackRequestGeneration++
        playbackNegotiationJob?.cancel()
        playbackNegotiationJob = null
        preparingResumeRequested = false
        current.prepared?.let(::releaseHeldPlayback)
        _state.value = current.previous
    }

    /**
     * Releases a [UiState.PreparingPlayback.prepared] session that was
     * negotiated while the cover was up but that the viewer abandoned without
     * ever pressing Resume (#211).
     */
    private fun releaseHeldPlayback(player: UiState.Player) {
        if (player.sessionReleased) return
        player.previous.embeddedCatalog()?.let { catalog ->
            releasePlaybackSession(catalog, player.serverId, player.sessionId)
        }
    }

    /**
     * Resume pressed on the [UiState.PreparingPlayback] cover. If negotiation
     * already finished, its parked session ([UiState.PreparingPlayback.prepared])
     * is committed and starts playing straight away — no intervening pause
     * overlay (#211). If it is still in flight, the intent is recorded so
     * [playEntry] starts playback the moment the session is ready instead of
     * opening paused, and the button becomes a "Starting…" indicator.
     */
    fun resumeFromPreparingPlayback() {
        val current = _state.value as? UiState.PreparingPlayback ?: return
        if (!current.startPaused || current.resumeRequested) return
        preparingResumeRequested = true
        holdPlaybackRequested = false
        val prepared = current.prepared
        if (prepared != null) {
            // Resume is when this Continue Watching asset is initially played.
            activePlaybackSessionStartedAtMs = SystemClock.elapsedRealtime()
            _state.value = prepared.copy(startPaused = false)
        } else {
            _state.value = current.copy(resumeRequested = true)
        }
    }

    /** The HDMI output was removed (#692), or another app took the sound
     * (#691), while something was still on its way: a stream being negotiated
     * opens paused, a queued next episode no longer starts by itself, and a
     * preview is dropped. */
    fun holdPendingPlayback() {
        continueAfterPreloadSessionId = null
        stopBrowsePreview()
        if (playbackNegotiationJob?.isActive != true) return
        holdPlaybackRequested = true
        preparingResumeRequested = false
        (_state.value as? UiState.PreparingPlayback)?.let {
            _state.value = it.copy(startPaused = true, resumeRequested = false)
        }
    }

    fun stopPlayback() {
        val current = _state.value
        if (current is UiState.Player) {
            continueAfterPreloadSessionId = null
            current.previous.embeddedCatalog()?.let { catalog ->
                if (!current.sessionReleased) {
                    releasePlaybackSession(catalog, current.serverId, current.sessionId)
                }
                current.preloadedNext?.let { prepared ->
                    releasePlaybackSession(catalog, prepared.serverId, prepared.sessionId)
                }
            }
            _state.value = current.previous
        }
    }

    /**
     * Stops every stream owned by this client when the Activity loses the
     * foreground: full-screen video/music, minimized music, browse previews,
     * prepared next episodes, and a replacement negotiation still in flight.
     * The Compose players pause synchronously on ON_PAUSE; this method removes
     * their state and releases all known server-side reservations.
     */
    fun stopAllStreaming() {
        val current = _state.value as? UiState.Player
        val minimized = _minimizedPlayer.value
        val pendingReplacement = pendingPlaybackReplacement?.player

        // Close an in-flight /play request while the Activity backgrounds.
        // CatalogSession eviction unblocks its blocking QUIC read and the
        // server owns cancellation-safe cleanup before returning a plan.
        playbackRequestGeneration++
        playbackNegotiationJob?.cancel()
        playbackNegotiationJob = null
        preparingResumeRequested = false
        pendingPlaybackReplacement = null
        continueAfterPreloadSessionId = null

        stopBrowsePreview()
        _minimizedPlayer.value = null
        when {
            current != null -> _state.value = current.previous
            _state.value == UiState.PlaybackLoading && pendingReplacement != null -> {
                _state.value = pendingReplacement.previous
            }
            _state.value is UiState.PreparingPlayback -> {
                val preparing = _state.value as UiState.PreparingPlayback
                preparing.prepared?.let(::releaseHeldPlayback)
                _state.value = preparing.previous
            }
        }

        listOfNotNull(current, minimized, pendingReplacement)
            .distinctBy { it.sessionId }
            .forEach { player ->
                player.previous.embeddedCatalog()?.let { catalog ->
                    if (!player.sessionReleased) {
                        releasePlaybackSession(catalog, player.serverId, player.sessionId)
                    }
                    player.preloadedNext?.let { prepared ->
                        releasePlaybackSession(catalog, prepared.serverId, prepared.sessionId)
                    }
                }
            }
    }

    fun backToDashboard() {
        val current = _state.value
        if (current is UiState.Catalog) {
            catalogUpdatesJob?.cancel()
            catalogUpdatesJob = null
            _state.value = UiState.Dashboard(dashboardDevices(current.dashboardDevices))
        }
    }

    /**
     * Opens a signaling session and, if that succeeds, resolves the
     * reflector's address and wires [catalogSession]'s [PunchFallback].
     * Best-effort and never fatal — see the class doc.
     */
    private suspend fun establishSignaling(baseUrl: String, accessToken: String, deviceId: String) {
        val (signalingClient, signalRx) = try {
            SignalingClient.connect(baseUrl, accessToken, deviceId, capabilities = playbackCapabilities)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            return
        }
        val reflectorAddr = try {
            resolveReflectorAddr(baseUrl, signalingClient.reflectorPorts)
        } catch (e: CancellationException) {
            signalingClient.close()
            throw e
        }
        if (reflectorAddr == null) {
            signalingClient.close()
            return
        }
        signaling?.close()
        signaling = signalingClient
        catalogSession.punchFallback = PunchFallback(signalingClient, signalRx, reflectorAddr, certFingerprint)
    }

    /** The reflector runs inside the STUN server process, so its address is the STUN host plus whichever port `hello_ack` advertised as live. */
    private suspend fun resolveReflectorAddr(baseUrl: String, reflectorPorts: List<Int>): InetSocketAddress? {
        val port = reflectorPorts.firstOrNull() ?: return null
        val host = baseUrl.removePrefix("https://").removePrefix("http://").substringBefore('/').substringBefore(':')
        return withContext(Dispatchers.IO) {
            runCatching { InetSocketAddress(InetAddress.getByName(host), port) }.getOrNull()
        }
    }

    /** Asks SWARM for the device list of every server this TV is on at once:
     * the servers don't depend on each other, so neither do the answers. A
     * library from a server that is gone goes with it. Null if nothing was asked. */
    private suspend fun fetchRosters(): RosterAnswer? {
        val api = client ?: return null
        val token = accessToken ?: return null
        // A temporary testing identity isn't on any of these lists.
        if (cachedSwarms.isEmpty() || _testingMode.value != null) return null
        val signedOut = hashSetOf<String>()
        val fetched = coroutineScope {
            cachedSwarms.map { swarm -> async { swarm.id to fetchRoster(api, token, swarm.id, signedOut) } }.awaitAll()
        }.toMap().filterKeys { id -> cachedSwarms.any { it.id == id } } // one may have been removed meanwhile
        // An answer about a sign-in that has since been replaced says nothing about the new one.
        if (fetched.isEmpty() || _testingMode.value != null || accessToken != token) return null
        // Some installs saved an id made up before SWARM assigned this TV one.
        fetched.values.filterIsInstance<RosterFetch.Loaded>()
            .firstNotNullOfOrNull { list ->
                list.devices.find { normalizeFingerprint(it.certFingerprint) == normalizeFingerprint(certFingerprint) }
            }
            ?.let { deviceId = it.deviceId }
        val demoSwarmIds = cachedSwarms.filter { it.name == DEMO_SERVER_NAME }.mapTo(hashSetOf()) { it.id }
        val listed = rosterServers.map { it.copy(swarmIds = it.swarmIds - signedOut) }
        rosterServers = mergeRosters(fetched, listed)
            .filterNot { it.fingerprint in removedServers }
            .map { server ->
                if (server.swarmIds.singleOrNull()?.let { it in demoSwarmIds } == true) {
                    server.copy(device = server.device.copy(name = DEMO_SERVER_NAME))
                } else {
                    server
                }
            }
        val serviceUnreachable = fetched.values.all { it is RosterFetch.Failed }
        // At once, before anything can be opened from the list just replaced.
        val leftLibrary = dropRemovedLibraries(serviceUnreachable)
        persistServers()
        return RosterAnswer(serviceUnreachable, leftLibrary)
    }

    /** Remembered so the saved library can be found before the service answers. */
    private suspend fun persistServers() {
        val servers = rosterServers
        if (_testingMode.value != null || servers == savedServers) return
        connectionStore.saveServers(servers)
        savedServers = servers
    }

    private suspend fun loadRoster(openBrowseWhenConnected: Boolean = false) {
        val answer = fetchRosters() ?: return
        if (answer.leftLibrary) return
        val serviceUnreachable = answer.serviceUnreachable

        val previous = _state.value as? UiState.Dashboard
        if (previous == null && !openBrowseWhenConnected) return
        val dashboard = UiState.Dashboard(
            devices = dashboardDevices(rosterServers.map { it.device }),
            serviceUnreachable = serviceUnreachable,
        )
        val connected = dashboard.devices.any(::isConnectedMediaServer)
        val gainedFirstConnection = previous != null && connected && !previous.devices.any(::isConnectedMediaServer)
        if (gainedFirstConnection || (openBrowseWhenConnected && connected)) {
            openCatalog(dashboard)
        } else {
            _state.value = dashboard
        }
    }

    /** [signedOut] gains [swarmId] if the service no longer knows this TV's sign-in. */
    private suspend fun fetchRoster(
        api: StunApiClient,
        token: String,
        swarmId: String,
        signedOut: MutableSet<String>,
    ): RosterFetch = try {
        RosterFetch.Loaded(api.swarmDevices(token, swarmId).devices)
    } catch (error: StunClientError) {
        if (error.removedThisTv) {
            RosterFetch.Removed
        } else {
            Log.w(logTag, "could not refresh a server's device list", error)
            // A demo that ended, for one: what the service last listed is not to be kept.
            if (error.isUnauthorized) signedOut += swarmId
            RosterFetch.Failed(error.message)
        }
    }

    private fun isConnectedMediaServer(device: SwarmDevice): Boolean =
        device.online &&
            device.isMediaServer() &&
            !isDisconnected(device)

    override fun onCleared() {
        catalogUpdatesJob?.cancel()
        clearTestingIdentity()
        lanDiscovery.close()
        signaling?.close()
        catalogSession.close()
        proxy.close()
    }
}

/**
 * Movie and episode previews begin within the 20–35% band instead of using
 * fixed minute offsets or sampling near the ending. Clamp only when a very
 * short video's remaining runtime cannot fit the full preview window.
 */
internal fun previewStartSeconds(durationSecs: Double?, fraction: Double): Long {
    val duration = durationSecs?.takeIf { it.isFinite() && it > 0.0 } ?: return 0L
    val latestFullPreviewStart = (duration - BROWSE_PREVIEW_DURATION_SECS).coerceAtLeast(0.0)
    return (duration * fraction.coerceIn(0.20, 0.35))
        .coerceAtMost(latestFullPreviewStart)
        .toLong()
}
