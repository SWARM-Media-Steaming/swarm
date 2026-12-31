package app.swarm.tv.app

import app.swarm.tv.BuildConfig
import android.content.Context
import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.source.LoadEventInfo
import androidx.media3.exoplayer.source.MediaLoadData
import app.swarm.tv.app.data.AndroidCapabilityProbe
import app.swarm.tv.app.data.showSeasonsTarget
import app.swarm.tv.app.data.AndroidCatalogCache
import app.swarm.tv.app.data.AndroidConnectionStore
import app.swarm.tv.app.data.AndroidClientNotificationStore
import app.swarm.tv.app.data.AndroidDeviceIdentity
import app.swarm.tv.app.data.AndroidDisconnectedServerStore
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.AndroidLanConnectionStore
import app.swarm.tv.app.data.AndroidLikedEntriesStore
import app.swarm.tv.app.data.AndroidProblemReportDiagnostics
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.app.data.AndroidTokenStore
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.app.data.ResolvedProblemNotification
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.LanPairingActivation
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.ServerCode
import app.swarm.tv.app.data.AndroidWatchStateStore
import app.swarm.tv.app.data.AndroidWatchlistStore
import app.swarm.tv.app.data.WatchlistKeys
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.TestingModeStatus
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.data.androidMachineId
import app.swarm.tv.app.data.resolveDeviceName
import app.swarm.tv.app.ui.components.SwarmStartupImage
import app.swarm.tv.app.ui.components.ClientToastHost
import app.swarm.tv.app.ui.components.WhileInFront
import app.swarm.tv.app.ui.components.rememberClientToastHostState
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.AlbumScreen
import app.swarm.tv.app.ui.screens.ArtistShelfScreen
import app.swarm.tv.app.ui.screens.BROWSE_ALL_TILE_FOCUS_KEY
import app.swarm.tv.app.ui.screens.CatalogScreen
import app.swarm.tv.app.ui.screens.BuzzScreen
import app.swarm.tv.app.ui.screens.CatalogBrowseState
import app.swarm.tv.app.ui.screens.CatalogPageCache
import app.swarm.tv.app.ui.screens.ExitConfirmOverlay
import app.swarm.tv.app.ui.screens.MiniPlayerBar
import app.swarm.tv.app.ui.screens.MovieDetailScreen
import app.swarm.tv.app.ui.screens.MovieShelfScreen
import app.swarm.tv.app.ui.screens.MusicPlayerScreen
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.app.ui.screens.PlaybackOutageTracker
import app.swarm.tv.app.ui.screens.PreparingPlaybackScreen
import app.swarm.tv.app.ui.screens.isServerOfflineLoadError
import app.swarm.tv.app.ui.screens.serverOfflineMediaSourceFactory
import app.swarm.tv.app.ui.screens.SeasonScreen
import app.swarm.tv.app.ui.screens.resumeEpisode
import app.swarm.tv.app.ui.screens.ShowShelfScreen
import app.swarm.tv.app.ui.screens.SwarmDashboardScreen
import app.swarm.tv.app.ui.screens.DemoConnectionScreen
import app.swarm.tv.app.ui.screens.SwarmSettingsScreen
import app.swarm.tv.app.ui.theme.SwarmBackdrop
import app.swarm.tv.app.ui.theme.SwarmError
import app.swarm.tv.app.ui.theme.SwarmText
import app.swarm.tv.app.ui.theme.SwarmTvTheme
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.ArtistGroup
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.SeasonGroup
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.catalog.RepeatMode
import app.swarm.tv.core.catalog.ShuffleMode
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.watch.WatchState
import java.io.IOException
import java.security.PrivateKey
import java.security.cert.X509Certificate
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.withContext

/** Resolved off the main thread in onCreate's setContent — see the comment there. */
private data class DeviceIdentity(
    val fingerprint: String,
    val certificate: X509Certificate,
    val privateKey: PrivateKey,
)

/** Identity plus the one-time decoder/display capability probe, both resolved
 * together off the main thread before the ViewModel is built. */
private data class StartupState(
    val identity: DeviceIdentity,
    val capabilities: CapabilityProfile,
)

/** How far before a song's end the next track's stream is negotiated so it
 * can be appended to the player and buffered for a seamless transition (#160). */
private const val PRELOAD_NEXT_TRACK_LEAD_MS = 30_000L

private const val EXTRA_ENABLE_TESTING_MODE = "app.swarm.tv.extra.ENABLE_TESTING_MODE"
private const val EXTRA_DISABLE_TESTING_MODE = "app.swarm.tv.extra.DISABLE_TESTING_MODE"
private const val EXTRA_TESTING_TOKEN = "app.swarm.tv.extra.TESTING_TOKEN"

class MainActivity : ComponentActivity() {
    private var frameJankMonitor: FrameJankMonitor? = null
    private var activeViewModel: SwarmViewModel? = null
    private val miniPlayerKeys = MiniPlayerKeys()

    override fun dispatchKeyEvent(event: android.view.KeyEvent): Boolean =
        miniPlayerKeys.dispatch(event) || super.dispatchKeyEvent(event)

    override fun onStart() {
        super.onStart()
        if (applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE != 0) {
            frameJankMonitor = FrameJankMonitor().also(FrameJankMonitor::start)
        }
    }

    override fun onStop() {
        frameJankMonitor?.stop()
        frameJankMonitor = null
        super.onStop()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Real bug this fixes: without an explicit edge-to-edge opt-in, some
        // real TV hardware lays this Activity's window out inset from the
        // actual display bounds — content renders centered with unused
        // space around it instead of filling the screen. Compose already
        // owns every inset/margin decision this app needs (the manual
        // overscan-safe padding below), so there's nothing this should be
        // deferring to the system for.
        enableEdgeToEdge()

        val tokenStore = AndroidTokenStore(applicationContext)
        val watchStateStore = AndroidWatchStateStore(applicationContext)
        val watchlistStore = AndroidWatchlistStore(applicationContext)
        val connectionStore = AndroidConnectionStore(applicationContext)
        val likedEntriesStore = AndroidLikedEntriesStore(applicationContext)
        val kidModeStore = AndroidKidModeStore(applicationContext)
        val clientNotificationStore = AndroidClientNotificationStore(applicationContext)
        val lanDiscovery = LanDiscoveryManager(applicationContext)
        val lanConnectionStore = AndroidLanConnectionStore(applicationContext)
        val disconnectedServerStore = AndroidDisconnectedServerStore(applicationContext)
        val catalogCache = AndroidCatalogCache(applicationContext)
        val machineId = androidMachineId(applicationContext)
        val defaultDeviceName = resolveDeviceName(applicationContext)
        val initialTestingToken = intent
            .takeIf { BuildConfig.TESTING_HOOKS && it.getBooleanExtra(EXTRA_ENABLE_TESTING_MODE, false) }
            ?.getStringExtra(EXTRA_TESTING_TOKEN)
        val resumeAfterRestart = ResumeAfterRestart.readFrom(intent).takeIf { savedInstanceState == null }

        setContent {
            SwarmTvTheme {
                SwarmBackdrop(modifier = Modifier.fillMaxSize()) backdrop@{
                    // AndroidDeviceIdentity touches AndroidKeyStore and, on
                    // first launch (or whenever the alias is missing),
                    // synchronously generates an EC keypair in secure
                    // hardware — slow enough on some real devices to
                    // noticeably delay time-to-first-frame if resolved
                    // before setContent() as this used to. Resolve it off
                    // the main thread instead and hold the loading frame
                    // (same one UiState.Loading already shows a moment
                    // later) until it's ready.
                    var startup by remember { mutableStateOf<StartupState?>(null) }
                    LaunchedEffect(Unit) {
                        startup = withContext(Dispatchers.IO) {
                            catalogCache.clearTestingResidue()
                            AndroidDeviceIdentity.clearTestingIdentity()
                            val identity = DeviceIdentity(
                                fingerprint = AndroidDeviceIdentity.ensureFingerprint(),
                                certificate = AndroidDeviceIdentity.certificate(),
                                privateKey = AndroidDeviceIdentity.privateKey(),
                            )
                            val capabilities = runCatching {
                                AndroidCapabilityProbe(applicationContext).probe()
                            }.getOrDefault(CapabilityProfile.fireTvBaseline())
                            StartupState(identity, capabilities)
                        }
                    }
                    val resolvedStartup = startup
                    if (resolvedStartup == null) {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            SwarmStartupImage()
                        }
                        return@backdrop
                    }
                    val resolvedIdentity = resolvedStartup.identity
                    val factory = remember(resolvedStartup) {
                        object : ViewModelProvider.Factory {
                            @Suppress("UNCHECKED_CAST")
                            override fun <T : ViewModel> create(modelClass: Class<T>): T =
                                SwarmViewModel(
                                    tokenStore,
                                    machineId,
                                    resolvedIdentity.fingerprint,
                                    resolvedIdentity.certificate,
                                    resolvedIdentity.privateKey,
                                    watchStateStore,
                                    watchlistStore,
                                    connectionStore,
                                    likedEntriesStore,
                                    kidModeStore,
                                    clientNotificationStore,
                                    lanDiscovery,
                                    lanConnectionStore,
                                    disconnectedServerStore,
                                    catalogCache,
                                    BuildConfig.SWARM_RENDEZVOUS_URL,
                                    AndroidProblemReportDiagnostics(
                                        applicationContext,
                                        "${BuildConfig.APPLICATION_ID} ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE}) ${BuildConfig.BUILD_TYPE}",
                                    ),
                                    playbackCapabilities = resolvedStartup.capabilities,
                                    testingModeAvailable = BuildConfig.TESTING_HOOKS,
                                    initialTestingToken = initialTestingToken,
                                    testingIdentityProvider = AndroidDeviceIdentity::testingIdentity,
                                    clearTestingIdentity = AndroidDeviceIdentity::clearTestingIdentity,
                                    resumeAfterRestart = resumeAfterRestart,
                                ) as T
                        }
                    }
                    val viewModel: SwarmViewModel = viewModel(factory = factory)
                    activeViewModel = viewModel
                    val toastHostState = rememberClientToastHostState()
                    LaunchedEffect(viewModel) {
                        viewModel.notifications.collect(toastHostState::show)
                    }
                    val state by viewModel.state.collectAsState()
                    val dashboard = state as? UiState.Dashboard
                    WhileInFront(
                        needed = dashboard?.connectionSetup == true && !dashboard.demoAvailable,
                        work = viewModel::watchDemoAvailability,
                    )
                    val likedFingerprints by viewModel.likedFingerprints.collectAsState()
                    val watchStates by viewModel.watchStates.collectAsState()
                    val watchlistKeys by viewModel.watchlistKeys.collectAsState()
                    val kidModeSettings by viewModel.kidModeSettings.collectAsState()
                    val resolvedProblemNotifications by viewModel.resolvedProblemNotifications.collectAsState()
                    val shuffleMode by viewModel.shuffleMode.collectAsState()
                    val repeatMode by viewModel.repeatMode.collectAsState()
                    val minimizedPlayer by viewModel.minimizedPlayer.collectAsState()
                    val browsePreviewState = viewModel.browsePreview.collectAsState()
                    val browsePreview by browsePreviewState
                    val lastReleasedPlaybackSession by viewModel.lastReleasedPlaybackSession.collectAsState()
                    val transportRecoveryGeneration by viewModel.transportRecoveryGeneration.collectAsState()
                    val lanServers by viewModel.lanServers.collectAsState()
                    val serverCode by viewModel.serverCode.collectAsState()
                    val lanPairingBusy by viewModel.lanPairingBusy.collectAsState()
                    val firstLibraryLoad by viewModel.firstLibraryLoad.collectAsState()
                    val lanPairingActivation by viewModel.lanPairingActivation.collectAsState()
                    val lanError by viewModel.lanError.collectAsState()
                    val manualLanServer by viewModel.manualLanServer.collectAsState()
                    val pairedLanFingerprints by viewModel.pairedLanFingerprints.collectAsState()
                    val pairedLanServers by viewModel.pairedLanServers.collectAsState()
                    val disconnectedServerFingerprints by viewModel.disconnectedServerFingerprints.collectAsState()
                    val unreachableServerFingerprints by viewModel.unreachableServerFingerprints.collectAsState()
                    val testingMode by viewModel.testingMode.collectAsState()
                    val isLikedCallback: (MergedEntry) -> Boolean = remember(likedFingerprints) {
                        { entry -> entry.entry.fingerprint in likedFingerprints }
                    }
                    HoldPendingPlaybackOnHdmiRemoval(viewModel)
                    SwarmApp(
                        miniPlayerKeys = miniPlayerKeys,
                        state = state,
                        catalogPages = viewModel.catalogPages,
                        defaultDeviceName = defaultDeviceName,
                        lanServers = lanServers,
                        lanPairingBusy = lanPairingBusy,
                        firstLibraryLoad = firstLibraryLoad,
                        lanPairingActivation = lanPairingActivation,
                        lanError = lanError,
                        pairedLanFingerprints = pairedLanFingerprints,
                        pairedLanServers = pairedLanServers,
                        disconnectedServerFingerprints = disconnectedServerFingerprints,
                        unreachableServerFingerprints = unreachableServerFingerprints,
                        testingMode = testingMode,
                        testingModeAvailable = BuildConfig.TESTING_HOOKS,
                        onConnectLan = viewModel::connectLanServer,
                        onStartLanPairing = viewModel::startLanPairing,
                        onCancelLanPairing = viewModel::cancelLanPairing,
                        manualLanServer = manualLanServer,
                        onFetchManualServer = viewModel::fetchManualLanServer,
                        onClearManualServer = viewModel::clearManualLanServer,
                        onDisconnectServer = viewModel::disconnectServer,
                        onReconnectServer = viewModel::reconnectServer,
                        onRemoveServer = viewModel::removeServer,
                        onEnableTestingMode = viewModel::enableTestingMode,
                        onDisableTestingMode = viewModel::disableTestingMode,
                        isLiked = isLikedCallback,
                        onToggleLike = viewModel::toggleLike,
                        watchStates = watchStates,
                        watchlistKeys = watchlistKeys,
                        onToggleMovieWatchlist = viewModel::toggleMovieWatchlist,
                        onToggleShowWatchlist = viewModel::toggleShowWatchlist,
                        kidModeSettings = kidModeSettings,
                        onEnableKidMode = viewModel::enableKidMode,
                        onUpdateKidModeRules = viewModel::updateKidModeRules,
                        onDisableKidMode = viewModel::disableKidMode,
                        resolvedProblemNotifications = resolvedProblemNotifications,
                        onDismissResolvedProblem = viewModel::dismissResolvedProblem,
                        onRefreshNotifications = viewModel::refreshResolutionNotifications,
                        shuffleMode = shuffleMode,
                        onToggleShuffle = viewModel::toggleShuffle,
                        repeatMode = repeatMode,
                        onPlayPrevious = viewModel::playPrevious,
                        onPreloadNextTrack = viewModel::preloadNextTrack,
                        onMusicPlaylistAdvanced = viewModel::onMusicPlaylistAdvanced,
                        minimizedPlayer = minimizedPlayer,
                        browsePreview = browsePreview,
                        browsePreviewNow = remember(browsePreviewState) { { browsePreviewState.value } },
                        onStartBrowsePreview = viewModel::startBrowsePreview,
                        onStopBrowsePreview = viewModel::stopBrowsePreview,
                        onFinishBrowsePreview = viewModel::finishBrowsePreview,
                        onMinimizePlayback = viewModel::minimizePlayback,
                        onRestoreMinimizedPlayback = viewModel::restoreMinimizedPlayback,
                        onStopMinimizedPlayback = viewModel::stopMinimizedPlayback,
                        onStopAllStreaming = viewModel::stopAllStreaming,
                        onTrackPlaybackEnded = viewModel::onTrackPlaybackEnded,
                        artistPhotoUrl = viewModel::artistPhotoUrl,
                        artistPhotoThumbnailUrl = viewModel::artistPhotoThumbnailUrl,
                        fullArtworkUrl = viewModel::fullArtworkUrl,
                        serverCode = serverCode.takeIf { testingMode == null },
                        onShowServerCode = { viewModel.showServerCode(defaultDeviceName) },
                        onStartDemo = { viewModel.startDemo(defaultDeviceName, BuildConfig.VERSION_NAME) },
                        onBackFromDemo = viewModel::backFromDemo,
                        onBrowseCatalog = viewModel::browseCatalog,
                        onStartBuzz = viewModel::startBuzz,
                        onAnswerBuzz = viewModel::answerBuzz,
                        onBuzzAction = viewModel::buzzAction,
                        onBackFromBuzz = viewModel::backFromBuzz,
                        onPlay = viewModel::play,
                        onPlayPaused = { entry -> viewModel.play(entry, startPaused = true) },
                        onPlayPauseRecommendation = viewModel::playPauseRecommendation,
                        onPlayNext = viewModel::playNext,
                        onCancelPlaybackPreparation = viewModel::cancelPlaybackPreparation,
                        onResumePreparingPlayback = viewModel::resumeFromPreparingPlayback,
                        onHoldPendingPlayback = viewModel::holdPendingPlayback,
                        onPreloadNextEpisode = viewModel::preloadNextEpisode,
                        onSeekPlayback = viewModel::seekPlayback,
                        onStopPlayback = viewModel::stopPlayback,
                        onBackToDashboard = viewModel::backToDashboard,
                        artworkUrl = viewModel::artworkUrl,
                        seasonArtworkUrl = viewModel::seasonArtworkUrl,
                        episodeArtworkUrl = viewModel::episodeArtworkUrl,
                        backdropUrl = viewModel::backdropUrl,
                        onReportProblem = viewModel::reportAssetProblem,
                        onShowSeasonsFromPause = viewModel::showSeasonsFromPause,
                        onSavePlaybackPosition = viewModel::savePlaybackPosition,
                        onRecoverExpiredPlaybackSession = viewModel::recoverExpiredPlaybackSession,
                        onServerOffline = viewModel::reportServerOffline,
                        onPlaybackRuntimeError = viewModel::reportPlaybackRuntimeError,
                        onPlaybackFrozen = { entry, positionSecs, startPaused ->
                            viewModel.restartFrozenPlayback(entry, positionSecs, startPaused)
                                ?.let { RestartActivity.restart(this@MainActivity, it) }
                        },
                        sceneFrameUrl = viewModel::sceneFrameUrl,
                        onPlaybackBuffering = viewModel::reportPlaybackBuffering,
                        onPlaybackQualityReduced = viewModel::reportPlaybackQualityReduced,
                        onOpenSettings = viewModel::openSettings,
                        onUpdateDeviceName = viewModel::updateDeviceName,
                        onBackFromSettings = viewModel::backFromSettings,
                        onOpenMovie = viewModel::openMovieDetail,
                        onBackFromMovie = viewModel::backFromMovieDetail,
                        onOpenMovieShelf = { title, movies, scopedToGenre ->
                            viewModel.openMovieShelf(movies, title, scopedToGenre)
                        },
                        onBackFromMovieShelf = viewModel::backFromMovieShelf,
                        onOpenArtistShelf = { title, artists, scopedToGenre ->
                            viewModel.openArtistShelf(artists, title, scopedToGenre)
                        },
                        onOpenArtist = viewModel::openArtistAlbums,
                        onBackFromArtistShelf = viewModel::backFromArtistShelf,
                        onBackFromArtistAlbums = viewModel::backFromArtistAlbums,
                        onOpenShowShelf = { title, shows, scopedToGenre ->
                            viewModel.openShowShelf(shows, title, scopedToGenre)
                        },
                        onOpenShow = viewModel::openShowSeasons,
                        onSelectShowSeason = viewModel::selectShowSeason,
                        onBackFromShowShelf = viewModel::backFromShowShelf,
                        onBackFromShowSeasons = viewModel::backFromShowSeasons,
                    )
                    ClientToastHost(
                        state = toastHostState,
                        modifier = Modifier
                            .fillMaxSize()
                            .align(Alignment.BottomEnd)
                            .padding(bottom = if (minimizedPlayer != null) 66.dp else 0.dp),
                    )
                    if (testingMode != null) {
                        lastReleasedPlaybackSession?.let { sessionId ->
                            Box(
                                Modifier.size(1.dp)
                                    .testTag(UatTestTags.PLAYBACK_RELEASED_PREFIX + sessionId),
                            )
                        }
                        Box(
                            Modifier.size(1.dp).testTag(
                                UatTestTags.TRANSPORT_RECOVERY_PREFIX + transportRecoveryGeneration,
                            ),
                        )
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (!BuildConfig.TESTING_HOOKS) return
        when {
            intent.getBooleanExtra(EXTRA_DISABLE_TESTING_MODE, false) ->
                activeViewModel?.disableTestingMode()
            intent.getBooleanExtra(EXTRA_ENABLE_TESTING_MODE, false) ->
                intent.getStringExtra(EXTRA_TESTING_TOKEN)?.let {
                    activeViewModel?.enableTestingModeForAutomation(it)
                }
        }
    }

    /** Instrumented-UAT hooks; ViewModel re-checks active debug testing mode before doing anything. */
    fun seekPlaybackNearEndForUat() {
        if (BuildConfig.TESTING_HOOKS) activeViewModel?.seekPlaybackNearEndForUat()
    }

    fun dropAndRecoverTransportForUat() {
        if (BuildConfig.TESTING_HOOKS) activeViewModel?.dropAndRecoverTransportForUat()
    }

    fun disableKidModeForUat() {
        if (BuildConfig.TESTING_HOOKS) activeViewModel?.disableKidMode()
    }
}

@Composable
private fun SwarmApp(
    miniPlayerKeys: MiniPlayerKeys,
    state: UiState,
    catalogPages: CatalogPageCache,
    defaultDeviceName: String,
    lanServers: List<LanServer>,
    lanPairingBusy: Boolean,
    firstLibraryLoad: Boolean,
    lanPairingActivation: LanPairingActivation?,
    lanError: String?,
    manualLanServer: LanServer?,
    pairedLanFingerprints: Set<String>,
    pairedLanServers: List<LanServer>,
    disconnectedServerFingerprints: Set<String>,
    unreachableServerFingerprints: Set<String>,
    testingMode: TestingModeStatus?,
    testingModeAvailable: Boolean,
    onConnectLan: (server: LanServer, deviceName: String) -> Unit,
    onStartLanPairing: (server: LanServer, deviceName: String) -> Unit,
    onCancelLanPairing: () -> Unit,
    onFetchManualServer: (String) -> Unit,
    onClearManualServer: () -> Unit,
    onDisconnectServer: (fingerprint: String) -> Unit,
    onReconnectServer: (fingerprint: String) -> Unit,
    onRemoveServer: (fingerprint: String) -> Unit,
    onEnableTestingMode: () -> Unit,
    onDisableTestingMode: () -> Unit,
    isLiked: (MergedEntry) -> Boolean,
    onToggleLike: (MergedEntry) -> Unit,
    watchStates: Map<String, WatchState>,
    watchlistKeys: Set<String>,
    onToggleMovieWatchlist: (MergedEntry) -> Unit,
    onToggleShowWatchlist: (ShowGroup) -> Unit,
    kidModeSettings: KidModeSettings?,
    onEnableKidMode: (pin: String, allowedKinds: Set<MediaKind>, allowedGenres: Set<String>?, maxMovieRating: String?, maxTvRating: String?) -> Unit,
    onUpdateKidModeRules: (allowedKinds: Set<MediaKind>, allowedGenres: Set<String>?, maxMovieRating: String?, maxTvRating: String?) -> Unit,
    onDisableKidMode: () -> Unit,
    resolvedProblemNotifications: List<ResolvedProblemNotification>,
    onDismissResolvedProblem: (ResolvedProblemNotification) -> Unit,
    onRefreshNotifications: () -> Unit,
    shuffleMode: ShuffleMode,
    onToggleShuffle: () -> Unit,
    repeatMode: RepeatMode,
    onPlayPrevious: () -> Unit,
    onPreloadNextTrack: (String) -> Unit,
    onMusicPlaylistAdvanced: (String?) -> Unit,
    minimizedPlayer: UiState.Player?,
    browsePreview: BrowsePreview?,
    /** [browsePreview], read where it is shown so the browse screens aren't redrawn around it. */
    browsePreviewNow: () -> BrowsePreview?,
    onStartBrowsePreview: (MergedEntry) -> Unit,
    onStopBrowsePreview: () -> Unit,
    onFinishBrowsePreview: (String) -> Unit,
    onMinimizePlayback: () -> Unit,
    onRestoreMinimizedPlayback: () -> Unit,
    onStopMinimizedPlayback: () -> Unit,
    onStopAllStreaming: () -> Unit,
    onTrackPlaybackEnded: () -> Unit,
    artistPhotoUrl: (MergedEntry) -> String?,
    artistPhotoThumbnailUrl: (MergedEntry) -> String?,
    fullArtworkUrl: (MergedEntry) -> String?,
    serverCode: ServerCode?,
    onShowServerCode: suspend () -> Unit,
    onStartDemo: () -> Unit,
    onBackFromDemo: () -> Unit,
    onBrowseCatalog: () -> Unit,
    onStartBuzz: (String) -> Unit,
    onAnswerBuzz: (String) -> Unit,
    onBuzzAction: (String) -> Unit,
    onBackFromBuzz: () -> Unit,
    onPlay: (MergedEntry) -> Unit,
    onPlayPaused: (MergedEntry) -> Unit,
    onPlayPauseRecommendation: (MergedEntry) -> Unit,
    onPlayNext: () -> Unit,
    onCancelPlaybackPreparation: () -> Unit,
    onResumePreparingPlayback: () -> Unit,
    onHoldPendingPlayback: () -> Unit,
    onPreloadNextEpisode: (String) -> Unit,
    onSeekPlayback: (positionSecs: Double, startPaused: Boolean) -> Unit,
    onStopPlayback: () -> Unit,
    onBackToDashboard: () -> Unit,
    artworkUrl: (MergedEntry) -> String?,
    seasonArtworkUrl: (MergedEntry) -> String?,
    episodeArtworkUrl: (MergedEntry) -> String?,
    backdropUrl: (MergedEntry) -> String?,
    onReportProblem: (MergedEntry, ProblemReportCategory) -> Unit,
    onShowSeasonsFromPause: () -> Unit,
    onSavePlaybackPosition: (entry: MergedEntry, positionSecs: Double, durationSecs: Double) -> Unit,
    onRecoverExpiredPlaybackSession: (sessionId: String, positionSecs: Double, context: String?) -> Unit,
    onServerOffline: (sessionId: String, context: String?) -> Unit,
    onPlaybackRuntimeError: (message: String, context: String?) -> Unit,
    onPlaybackFrozen: (entry: MergedEntry, positionSecs: Double, startPaused: Boolean) -> Unit,
    sceneFrameUrl: (player: UiState.Player, secs: Long) -> String,
    onPlaybackBuffering: () -> Unit,
    onPlaybackQualityReduced: () -> Unit,
    onOpenSettings: () -> Unit,
    onUpdateDeviceName: (name: String) -> Unit,
    onBackFromSettings: () -> Unit,
    onOpenMovie: (MergedEntry) -> Unit,
    onBackFromMovie: () -> Unit,
    onOpenMovieShelf: (String, List<MergedEntry>, Boolean) -> Unit,
    onBackFromMovieShelf: () -> Unit,
    onOpenArtistShelf: (String, List<ArtistGroup>, Boolean) -> Unit,
    onOpenArtist: (ArtistGroup, String?) -> Unit,
    onBackFromArtistShelf: () -> Unit,
    onBackFromArtistAlbums: () -> Unit,
    onOpenShowShelf: (String, List<ShowGroup>, Boolean) -> Unit,
    onOpenShow: (ShowGroup, String?) -> Unit,
    onSelectShowSeason: (SeasonGroup?) -> Unit,
    onBackFromShowShelf: () -> Unit,
    onBackFromShowSeasons: () -> Unit,
) {
    // Real Fire TV hardware (and TVs generally) can crop a border of the
    // rendered frame via overscan — content with no safe margin renders
    // correctly on this machine's screenshot but gets clipped by the
    // physical bezel on the actual TV. Google's TV design guidance is a
    // 5% action-safe margin (2.5% each side); computed from the real
    // reported screen size via LocalConfiguration rather than a fixed dp
    // value so it scales correctly across different real Fire TV models'
    // resolutions/densities. Not applied to PlayerScreen: video content is
    // meant to fill the screen edge-to-edge — padding it would just look
    // like unwanted letterboxing, and it's the one screen where overscan
    // cropping a sliver of picture is the normal, expected trade-off every
    // TV app makes.
    // Which card was last opened from CatalogScreen's own top-level Movies/
    // Shows/Music rows — hoisted here, not inside CatalogScreen itself,
    // because CatalogScreen is a brand-new composable instance every time
    // the UiState swaps away from and back to Catalog (its own `remember`ed
    // state doesn't survive that), while SwarmApp never gets torn down
    // across state changes. Read back by CatalogScreen's
    // initialFocus{Movie,Show,Artist}Key params below — see that screen's
    // own doc comment on those for how they're used.
    var lastFocusedMovieKey by remember { mutableStateOf<String?>(null) }
    var lastFocusedShowKey by remember { mutableStateOf<String?>(null) }
    var lastFocusedArtistKey by remember { mutableStateOf<String?>(null) }
    var catalogBrowseState by remember { mutableStateOf(CatalogBrowseState()) }
    var showCatalogExitConfirm by remember { mutableStateOf(false) }

    // The one track session actually live right now, whichever of the two
    // places it can be is holding it — see minimizePlayback's doc comment.
    // At most one of these is ever non-null.
    val activeMusicSession = (state as? UiState.Player)?.takeIf { it.entry.entry.kind == MediaKind.TRACK } ?: minimizedPlayer

    // Hoisted above both MusicPlayerScreen and MiniPlayerBar, keyed on the
    // music *queue* id (#160) — stable across auto-advancing from track to
    // track, unlike sessionId — so a song ending promotes the next track
    // into the same player instance, keeping the item that
    // preloadNextTrack already appended and buffered instead of tearing the
    // for safety when there is no queue id. This is also *why* track
    // playback survives minimizing away from MusicPlayerScreen's own
    // composition, unlike PlayerScreen's video player, which is
    // deliberately still tied to its own screen (movies/episodes never
    // minimize, so there's nothing to hoist for). `remember` with a key
    // already gives "build a new one when the key changes, otherwise keep
    // the existing instance" for free — no separate hand-rolled holder
    // class needed.
    val context = LocalContext.current
    val musicPlayer = remember(activeMusicSession?.musicQueueId ?: activeMusicSession?.sessionId) {
        activeMusicSession?.let { session ->
            buildMusicPlayer(context, onSongEnded = onTrackPlaybackEnded)
                .apply {
                setMediaItem(MediaItem.Builder().setUri(Uri.parse(session.url)).setMediaId(session.title).build())
                if (session.resumePositionSecs > 0) seekTo(resumePositionMs(session.resumePositionSecs))
                playWhenReady = !session.startPaused
                prepare()
            }
        }
    }
    // The listeners below outlive any single track now that the player is
    // queue-keyed, so they must read the *current* session rather than the
    // one captured when the player was built.
    val currentMusicSession = rememberUpdatedState(activeMusicSession)
    // Another app has the sound: nothing still on its way may take it back.
    val musicPreviewHandoff = remember(musicPlayer) {
        MusicPreviewHandoff { forGood -> if (forGood) onHoldPendingPlayback() else onStopBrowsePreview() }
    }
    PausePlayerWhenAppBackgrounded(musicPlayer) { musicPreviewHandoff.cancel() }
    // Starts false when the song opens paused, or another app's hold on audio
    // focus refused playback.
    var musicIsPlaying by remember(musicPlayer) { mutableStateOf(musicPlayer?.playWhenReady != false) }
    var musicIsLoading by remember(musicPlayer) { mutableStateOf(true) }
    var musicPositionMs by remember(musicPlayer) { mutableLongStateOf(0L) }
    val musicPlaybackOutage = remember(musicPlayer) { PlaybackOutageTracker() }
    var musicPausedForHdmi by remember(musicPlayer) { mutableStateOf(false) }
    // The shared call above pauses, and drops any preview handoff so a preview
    // that ends afterwards cannot restart the song. A song also has to keep
    // its place.
    OnHdmiOutputRemoved(enabled = musicPlayer != null) {
        musicPausedForHdmi = true
        val player = musicPlayer ?: return@OnHdmiOutputRemoved
        currentMusicSession.value?.let { session ->
            val positionSecs = session.positionOffsetSecs + player.currentPosition / 1000.0
            val durationSecs = player.duration.takeIf { it != C.TIME_UNSET }
                ?.let { session.positionOffsetSecs + it / 1000.0 } ?: 0.0
            onSavePlaybackPosition(session.entry, positionSecs, session.mediaDurationSecs ?: durationSecs)
        }
    }

    // Keep the hoisted player's playlist tracking the active session as it
    // advances from song to song (#160). The player instance itself
    // survives — it is keyed on musicQueueId — so this only ever nudges the
    // playlist: load a song it doesn't have yet (the one unavoidable buffer,
    // at the start of a listening session or after a jump the preload did
    // not cover), seek to one already queued and buffered as the next item,
    // or just trim the finished leading item(s).
    LaunchedEffect(musicPlayer, activeMusicSession?.sessionId, activeMusicSession?.url) {
        val player = musicPlayer ?: return@LaunchedEffect
        val session = activeMusicSession ?: return@LaunchedEffect
        val index = (0 until player.mediaItemCount).firstOrNull {
            player.getMediaItemAt(it).localConfiguration?.uri?.toString() == session.url
        }
        when {
            index == null -> {
                player.setMediaItem(
                    MediaItem.Builder().setUri(Uri.parse(session.url)).setMediaId(session.title).build(),
                )
                if (session.resumePositionSecs > 0) player.seekTo(resumePositionMs(session.resumePositionSecs))
                player.playWhenReady = !session.startPaused
                player.prepare()
            }
            index > player.currentMediaItemIndex -> {
                player.seekToDefaultPosition(index)
                player.playWhenReady = true
                // Only does anything if the song before it had expired while
                // paused, which leaves the player stopped.
                player.prepare()
            }
        }
        while (player.mediaItemCount > 1 && player.currentMediaItemIndex > 0) {
            player.removeMediaItem(0)
        }
    }

    // Append the track preloadNextTrack negotiated so ExoPlayer buffers it
    // ahead of time and crosses into it with no gap — and drop a stale
    // queued item first (a shuffle-mode change replaces the preloaded next
    // with a different track, whose old stream toggleShuffle already
    // released, so it must not stay queued for playback).
    LaunchedEffect(musicPlayer, activeMusicSession?.sessionId, activeMusicSession?.preloadedNext?.url) {
        val player = musicPlayer ?: return@LaunchedEffect
        val session = activeMusicSession ?: return@LaunchedEffect
        val preloadedUrl = session.preloadedNext?.url
        while (player.mediaItemCount > player.currentMediaItemIndex + 1) {
            val tailIndex = player.mediaItemCount - 1
            val tailUrl = player.getMediaItemAt(tailIndex).localConfiguration?.uri?.toString()
            if (tailUrl == preloadedUrl || tailUrl == session.url) break
            player.removeMediaItem(tailIndex)
        }
        if (preloadedUrl != null) {
            val alreadyQueued = (0 until player.mediaItemCount).any {
                player.getMediaItemAt(it).localConfiguration?.uri?.toString() == preloadedUrl
            }
            if (!alreadyQueued) {
                player.addMediaItem(
                    MediaItem.Builder().setUri(Uri.parse(preloadedUrl)).setMediaId(session.preloadedNext!!.title).build(),
                )
            }
        }
    }

    // Ask the ViewModel to negotiate the next track once the current one is
    // within PRELOAD_NEXT_TRACK_LEAD_MS of its end, so the append above can
    // happen before playback reaches the seam.
    LaunchedEffect(musicPlayer, activeMusicSession?.sessionId) {
        val session = activeMusicSession ?: return@LaunchedEffect
        val player = musicPlayer ?: return@LaunchedEffect
        while (true) {
            val duration = player.duration
            val remaining = if (duration == C.TIME_UNSET) Long.MAX_VALUE else duration - player.currentPosition
            if (remaining in 0..PRELOAD_NEXT_TRACK_LEAD_MS) onPreloadNextTrack(session.sessionId)
            delay(1_000)
        }
    }

    // One set of actions for the music screen, the mini player's media keys
    // and the system's media session.
    val musicOffsetMs = ((activeMusicSession?.positionOffsetSecs ?: 0.0) * 1000.0).toLong()
    val musicControls = musicControls(
        player = musicPlayer,
        offsetMs = musicOffsetMs,
        handoff = musicPreviewHandoff,
        stopPreview = onStopBrowsePreview,
        next = onPlayNext,
        previousTrack = onPlayPrevious,
    )
    PublishPlaybackSession(
        player = musicPlayer,
        nowPlaying = activeMusicSession?.let { session ->
            NowPlaying(
                title = session.entry.entry.scrapedTitle ?: session.entry.entry.title,
                artist = session.entry.entry.artist,
                album = session.entry.entry.album,
                artworkUrl = artworkUrl(session.entry),
                positionOffsetMs = musicOffsetMs,
                durationMs = session.mediaDurationSecs?.let { (it * 1000.0).toLong() },
            )
        },
        controls = musicControls,
    )
    // Only from a browse screen: a full player screen reads the keys itself.
    val keysReachMiniPlayer = minimizedPlayer != null && state !is UiState.Player
    SideEffect { miniPlayerKeys.controls = musicControls.takeIf { keysReachMiniPlayer } }

    PauseMusicForPreview(
        player = musicPlayer,
        previewSessionId = browsePreview?.takeIf { !it.released }?.sessionId,
        handoff = musicPreviewHandoff,
    )

    // Lyrics need a lightweight playhead clock, but only while the full
    // music screen is visible. The minimized player does not trigger a
    // quarter-second recomposition loop across the browsing UI.
    LaunchedEffect(musicPlayer, (state as? UiState.Player)?.sessionId) {
        val visibleSession = (state as? UiState.Player)?.takeIf { it.entry.entry.kind == MediaKind.TRACK }
            ?: return@LaunchedEffect
        while (true) {
            musicPositionMs = (visibleSession.positionOffsetSecs * 1000.0).toLong() + (musicPlayer?.currentPosition ?: 0L)
            delay(250)
        }
    }

    // Repeat-song loops the current stream seamlessly in ExoPlayer itself
    // rather than renegotiating the same track on every ENDED (#161). The
    // other two repeat states advance normally — repeat-album's wrap lives
    // in CatalogGrouping.nextTrack, driving the same preload/advance path
    // as any other track change.
    LaunchedEffect(musicPlayer, repeatMode) {
        musicPlayer?.repeatMode =
            if (repeatMode == RepeatMode.ONE) Player.REPEAT_MODE_ONE else Player.REPEAT_MODE_OFF
    }

    DisposableEffect(musicPlayer) {
        val player = musicPlayer
        val analyticsListener = object : AnalyticsListener {
            override fun onLoadError(
                eventTime: AnalyticsListener.EventTime,
                loadEventInfo: LoadEventInfo,
                mediaLoadData: MediaLoadData,
                error: IOException,
                wasCanceled: Boolean,
            ) {
                if (player == null || wasCanceled || !isServerOfflineLoadError(error)) return
                val failureContext =
                    "position_ms=${player.currentPosition}; buffered_position_ms=${player.bufferedPosition}; " +
                        "load_error=${error.javaClass.simpleName}: ${error.message.orEmpty()}"
                musicPlaybackOutage.onLoadError(failureContext, player.playbackState)?.let { context ->
                    currentMusicSession.value?.let { session -> onServerOffline(session.sessionId, context) }
                }
                if (player.playbackState == Player.STATE_BUFFERING) musicIsLoading = true
            }

            override fun onLoadCompleted(
                eventTime: AnalyticsListener.EventTime,
                loadEventInfo: LoadEventInfo,
                mediaLoadData: MediaLoadData,
            ) {
                musicPlaybackOutage.onLoadCompleted()
                if (player?.playbackState == Player.STATE_READY) musicIsLoading = false
            }
        }
        val listener = object : Player.Listener {
            override fun onIsPlayingChanged(isPlaying: Boolean) {
                musicIsPlaying = isPlaying
            }
            override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                // A player that never got going reports no isPlaying change.
                if (playWhenReady) musicPausedForHdmi = false else musicIsPlaying = false
            }
            override fun onPlaybackStateChanged(playbackState: Int) {
                if (playbackState == Player.STATE_READY || playbackState == Player.STATE_ENDED) musicIsLoading = false
                musicPlaybackOutage.onPlaybackStateChanged(playbackState)?.let { context ->
                    currentMusicSession.value?.let { session -> onServerOffline(session.sessionId, context) }
                }
                if (playbackState == Player.STATE_BUFFERING && musicPlaybackOutage.isPending) musicIsLoading = true
            }

            override fun onMediaItemTransition(mediaItem: MediaItem?, reason: Int) {
                // The player reached the end of a song and moved on to the
                // track preloadNextTrack appended — promote it in the
                // ViewModel so state follows the seamless transition (#160).
                if (reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO) {
                    // The appended item's HLS playlist can still be
                    // #EXT-X-PLAYLIST-TYPE:EVENT (still transcoding, or not
                    // yet finalized with #EXT-X-ENDLIST) at the moment
                    // ExoPlayer buffers it ahead of time. ExoPlayer's default
                    // position for a still-"live" playlist is its live edge,
                    // not its start, so a natural gapless transition can
                    // otherwise begin the next track a few seconds from its
                    // *end* instead of its beginning (#274) even though
                    // every explicit skip/negotiation path in the ViewModel
                    // already forces position 0 for a queue transition. Force
                    // it here too rather than trusting ExoPlayer's own
                    // default-position resolution for this one path.
                    player?.seekTo(0L)
                    onMusicPlaylistAdvanced(mediaItem?.localConfiguration?.uri?.toString())
                }
            }

            override fun onPlayerError(error: PlaybackException) {
                val session = currentMusicSession.value ?: return
                val activePlayer = player ?: return
                musicIsLoading = false

                // A restarted server accepts the proxy connection again but
                // cannot restore its old in-memory playback session, so the
                // first successful request is a 404. Music used to stop here
                // because only PlayerScreen's video listener renegotiated.
                val holdPaused = musicPausedForHdmi && !activePlayer.playWhenReady
                activePlayer.reopenIfExpired(error, opensPaused = holdPaused) { context ->
                    // The viewer may have skipped to another song meanwhile.
                    if (currentMusicSession.value?.sessionId != session.sessionId) return@reopenIfExpired
                    musicIsLoading = true
                    val positionSecs =
                        session.positionOffsetSecs + activePlayer.currentPosition.coerceAtLeast(0L) / 1000.0
                    onRecoverExpiredPlaybackSession(session.sessionId, positionSecs, context)
                    if (holdPaused) onHoldPendingPlayback()
                }
            }
        }
        player?.addAnalyticsListener(analyticsListener)
        player?.addListener(listener)
        onDispose {
            player?.removeAnalyticsListener(analyticsListener)
            player?.removeListener(listener)
            // Position save-on-exit for whichever session *this* player
            // instance was actually playing — mirrors PlayerScreen's own
            // onDispose save, needed here too since this player now
            // outlives any single screen's composition.
            currentMusicSession.value?.let { session ->
                val positionSecs = session.positionOffsetSecs + (player?.currentPosition ?: 0L) / 1000.0
                val durationSecs = player?.duration?.takeIf { it != C.TIME_UNSET }?.let { session.positionOffsetSecs + it / 1000.0 } ?: 0.0
                onSavePlaybackPosition(session.entry, positionSecs, session.mediaDurationSecs ?: durationSecs)
            }
            musicPreviewHandoff.cancel()
            player?.release()
        }
    }

    // Prevent Fire TV's screensaver/sleep timeout from replacing SWARM with
    // a black screen or launcher while media is active. Music playback is
    // hoisted and can continue behind any browse screen, so this must live
    // here rather than only in MusicPlayerScreen. FLAG_KEEP_SCREEN_ON is
    // foreground-only and is cleared immediately on pause/end/disposal; a
    // broad wake lock would outlive the UI and is neither needed nor wanted.
    val videoPlaybackActive = (state as? UiState.Player)
        ?.entry?.entry?.kind
        ?.let { it != MediaKind.TRACK } == true
    KeepScreenAwakeWhile(
        videoPlaybackActive ||
            (activeMusicSession != null && musicIsPlaying) ||
            (browsePreview != null && !browsePreview.released),
    )

    // #78: Home and Power are intercepted by Fire TV before key dispatch.
    // ON_PAUSE is the earliest reliable foreground-loss signal, so stop every
    // client/server stream here instead of waiting for the later ON_STOP.
    val lifecycleOwner = LocalLifecycleOwner.current
    val latestOnStopAllStreaming = rememberUpdatedState(onStopAllStreaming)
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) latestOnStopAllStreaming.value()
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    val config = LocalConfiguration.current
    val contentModifier = if (state is UiState.Player || state is UiState.PlaybackLoading || state is UiState.PreparingPlayback) {
        Modifier.fillMaxSize()
    } else {
        Modifier.fillMaxSize().padding(
            horizontal = (config.screenWidthDp * 0.025f).dp,
            vertical = (config.screenHeightDp * 0.025f).dp,
        )
    }
    Box(modifier = contentModifier) {
        when (state) {
            is UiState.Loading ->
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    SwarmStartupImage()
                }
            is UiState.PlaybackLoading ->
                Box(Modifier.fillMaxSize().background(Color.Black)) {
                    LaunchedEffect(Unit) {
                        onPlaybackBuffering()
                    }
                }
            is UiState.PreparingPlayback ->
                PreparingPlaybackScreen(
                    title = state.title,
                    artworkUrl = state.artworkUrl,
                    startPaused = state.startPaused,
                    resumeRequested = state.resumeRequested,
                    ready = state.prepared != null,
                    onResume = onResumePreparingPlayback,
                    onCancel = onCancelPlaybackPreparation,
                )
            is UiState.ConnectingDemo ->
                DemoConnectionScreen(error = state.error, onBack = onBackFromDemo)
            is UiState.Dashboard ->
                SwarmDashboardScreen(
                    connectionSetup = state.connectionSetup,
                    devices = state.devices,
                    lanServers = lanServers,
                    pairedLanServers = pairedLanServers,
                    pairedLanFingerprints = pairedLanFingerprints,
                    disconnectedServerFingerprints = disconnectedServerFingerprints,
                    unreachableServerFingerprints = unreachableServerFingerprints,
                    lanPairingBusy = lanPairingBusy,
                    firstLibraryLoad = firstLibraryLoad,
                    lanPairingActivation = lanPairingActivation,
                    lanError = lanError,
                    manualLanServer = manualLanServer,
                    deviceName = defaultDeviceName,
                    onFetchManualServer = onFetchManualServer,
                    onClearManualServer = onClearManualServer,
                    serverCode = serverCode,
                    serviceUnreachable = state.serviceUnreachable,
                    onBrowseCatalog = onBrowseCatalog,
                    onOpenSettings = onOpenSettings,
                    onShowServerCode = onShowServerCode,
                    onTryDemo = onStartDemo.takeIf { state.connectionSetup && state.demoAvailable },
                    onConnectLan = onConnectLan,
                    onStartLanPairing = onStartLanPairing,
                    onCancelLanPairing = onCancelLanPairing,
                    onDisconnectServer = onDisconnectServer,
                    onReconnectServer = onReconnectServer,
                    onRemoveServer = onRemoveServer,
                    onBackToBrowse = onBrowseCatalog,
                )
            is UiState.Settings ->
                SwarmSettingsScreen(
                    deviceName = state.deviceName,
                    busy = state.busy,
                    errorMessage = state.error,
                    onUpdateDeviceName = onUpdateDeviceName,
                    onBack = onBackFromSettings,
                    kidModeSettings = kidModeSettings,
                    availableGenres = state.availableGenres,
                    onEnableKidMode = onEnableKidMode,
                    onUpdateKidModeRules = onUpdateKidModeRules,
                    onDisableKidMode = onDisableKidMode,
                    notifications = resolvedProblemNotifications,
                    onDismissNotification = onDismissResolvedProblem,
                    onRefreshNotifications = onRefreshNotifications,
                    testingModeAvailable = testingModeAvailable,
                    testingMode = testingMode,
                    onEnableTestingMode = onEnableTestingMode,
                    onDisableTestingMode = onDisableTestingMode,
                )
            is UiState.Catalog ->
                CatalogScreen(
                    entries = state.entries,
                    loading = state.loading,
                    firstLoad = state.firstLoad,
                    // Said even for a single server: its saved library is still shown.
                    unreachable = state.unreachable,
                    playbackError = state.playbackError,
                    artworkUrl = artworkUrl,
                    artistPhotoUrl = artistPhotoThumbnailUrl,
                    onOpenMovie = { entry ->
                        lastFocusedMovieKey = entry.entry.entryKey
                        lastFocusedShowKey = null
                        lastFocusedArtistKey = null
                        onOpenMovie(entry)
                    },
                    // A Browse All tile press remembers a per-kind sentinel so
                    // pressing Back out of the full grid lands focus back on
                    // that tile rather than the top of the page (#159).
                    onOpenMovieShelf = { title, movies, scopedToGenre ->
                        lastFocusedMovieKey = BROWSE_ALL_TILE_FOCUS_KEY
                        lastFocusedShowKey = null
                        lastFocusedArtistKey = null
                        onOpenMovieShelf(title, movies, scopedToGenre)
                    },
                    onOpenArtistShelf = { title, artists, scopedToGenre ->
                        lastFocusedMovieKey = null
                        lastFocusedShowKey = null
                        lastFocusedArtistKey = BROWSE_ALL_TILE_FOCUS_KEY
                        onOpenArtistShelf(title, artists, scopedToGenre)
                    },
                    onOpenArtist = { artist, genreScope ->
                        lastFocusedMovieKey = null
                        lastFocusedShowKey = null
                        lastFocusedArtistKey = artist.artist
                        onOpenArtist(artist, genreScope)
                    },
                    onOpenShowShelf = { title, shows, scopedToGenre ->
                        lastFocusedMovieKey = null
                        lastFocusedShowKey = BROWSE_ALL_TILE_FOCUS_KEY
                        lastFocusedArtistKey = null
                        onOpenShowShelf(title, shows, scopedToGenre)
                    },
                    onOpenShow = { show, genreScope ->
                        lastFocusedMovieKey = null
                        lastFocusedShowKey = show.show
                        lastFocusedArtistKey = null
                        onOpenShow(show, genreScope)
                    },
                    onOpenSwarm = {
                        showCatalogExitConfirm = false
                        onBackToDashboard()
                    },
                    onOpenBuzz = { onStartBuzz("choose") },
                    onBack = {
                        val unreachableIds = state.unreachable.mapTo(mutableSetOf()) { it.deviceId }
                        val hasConnectedServer = state.devices.any {
                            (it.deviceType == app.swarm.tv.core.rest.DeviceType.SERVER ||
                                it.deviceType == app.swarm.tv.core.rest.DeviceType.BOTH) &&
                                it.online && it.deviceId !in unreachableIds
                        }
                        if (hasConnectedServer) {
                            showCatalogExitConfirm = true
                        } else {
                            onBackToDashboard()
                        }
                    },
                    initialFocusMovieKey = lastFocusedMovieKey,
                    initialFocusShowKey = lastFocusedShowKey,
                    initialFocusArtistKey = lastFocusedArtistKey,
                    isLiked = isLiked,
                    watchStates = watchStates,
                    watchlistKeys = watchlistKeys,
                    onPlay = onPlay,
                    onPlayPaused = onPlayPaused,
                    preview = browsePreviewNow,
                    onStartPreview = onStartBrowsePreview,
                    onStopPreview = onStopBrowsePreview,
                    onPreviewFinished = onFinishBrowsePreview,
                    initialBrowseState = catalogBrowseState,
                    onBrowseStateChange = { catalogBrowseState = it },
                    restriction = state.restriction,
                    pages = catalogPages,
                )
            is UiState.Buzz ->
                BuzzScreen(
                    response = state.response,
                    loading = state.loading,
                    error = state.error,
                    onChoice = onAnswerBuzz,
                    onAction = onBuzzAction,
                    onBack = onBackFromBuzz,
                )
            is UiState.ArtistShelf ->
                ArtistShelfScreen(
                    state.artists,
                    artworkUrl = artworkUrl,
                    artistPhotoUrl = artistPhotoThumbnailUrl,
                    title = state.title,
                    onOpenArtist = { artist ->
                        lastFocusedMovieKey = null
                        lastFocusedShowKey = null
                        lastFocusedArtistKey = artist.artist
                        onOpenArtist(artist, null)
                    },
                    onBack = onBackFromArtistShelf,
                    initialFocusKey = lastFocusedArtistKey,
                )
            is UiState.ArtistAlbums ->
                AlbumScreen(
                    state.artist,
                    artworkUrl,
                    onPlay = onPlay,
                    onBack = onBackFromArtistAlbums,
                    initialAlbumKey = state.initialAlbum,
                    activeTrackKey = activeMusicSession?.entry?.entry?.entryKey,
                )
            is UiState.MovieShelf ->
                MovieShelfScreen(
                    state.movies,
                    artworkUrl,
                    title = state.title,
                    onOpenMovie = { entry ->
                        lastFocusedMovieKey = entry.entry.entryKey
                        lastFocusedShowKey = null
                        lastFocusedArtistKey = null
                        onOpenMovie(entry)
                    },
                    onBack = onBackFromMovieShelf,
                    initialFocusKey = lastFocusedMovieKey,
                    preview = browsePreviewNow,
                    onStartPreview = onStartBrowsePreview,
                    onStopPreview = onStopBrowsePreview,
                    onPreviewFinished = onFinishBrowsePreview,
                )
            is UiState.MovieDetail ->
                MovieDetailScreen(
                    state.entry,
                    state.extras,
                    fullArtworkUrl,
                    backdropUrl,
                    onPlay = onPlay,
                    onBack = onBackFromMovie,
                    onReportProblem = onReportProblem,
                    isLiked = isLiked(state.entry),
                    onToggleLike = { onToggleLike(state.entry) },
                    isWatchlisted = WatchlistKeys.movie(state.entry) in watchlistKeys,
                    onToggleWatchlist = { onToggleMovieWatchlist(state.entry) },
                )
            is UiState.ShowShelf ->
                ShowShelfScreen(
                    state.shows,
                    artworkUrl,
                    title = state.title,
                    onOpenShow = { show ->
                        lastFocusedMovieKey = null
                        lastFocusedShowKey = show.show
                        lastFocusedArtistKey = null
                        onOpenShow(show, null)
                    },
                    onBack = onBackFromShowShelf,
                    initialFocusKey = lastFocusedShowKey,
                    preview = browsePreviewNow,
                    onStartPreview = onStartBrowsePreview,
                    onStopPreview = onStopBrowsePreview,
                    onPreviewFinished = onFinishBrowsePreview,
                )
            is UiState.ShowSeasons -> {
                // The most recently started-but-unfinished episode of this
                // show, if any — surfaces a Resume button on the season list
                // even when the show has aged out of the 6-item Continue
                // Watching row (#152). Pressing it starts playback straight
                // from the saved position — no second, paused Resume cover
                // (#496): the viewer already chose Resume on this screen.
                val resumeTarget = remember(state.show, watchStates) {
                    resumeEpisode(state.show, watchStates)
                }
                SeasonScreen(
                    state.show,
                    seasonArtworkUrl = seasonArtworkUrl,
                    episodeArtworkUrl = episodeArtworkUrl,
                    onPlayEpisode = onPlay,
                    onBack = onBackFromShowSeasons,
                    selectedSeason = state.selectedSeason,
                    onSelectSeason = onSelectShowSeason,
                    isWatchlisted = WatchlistKeys.show(state.show) in watchlistKeys,
                    onToggleWatchlist = { onToggleShowWatchlist(state.show) },
                    onResume = resumeTarget?.let { episode -> { onPlay(episode) } },
                    watchStates = watchStates,
                    focusEpisodeFingerprint = state.focusEpisodeFingerprint,
                )
            }
            is UiState.Player ->
                if (state.entry.entry.kind == MediaKind.TRACK) {
                    MusicPlayerScreen(
                        entry = state.entry,
                        nextTitle = state.nextEntry?.let { it.entry.displayTitle() },
                        isPlaying = musicIsPlaying,
                        isLoading = musicIsLoading,
                        shuffleMode = shuffleMode,
                        isLiked = isLiked(state.entry),
                        artworkUrl = fullArtworkUrl(state.entry),
                        artistPhotoUrl = artistPhotoUrl(state.entry),
                        lyrics = state.lyrics,
                        positionMs = musicPositionMs,
                        onTogglePlayPause = musicControls.togglePlayPause,
                        onPlay = musicControls.play,
                        onPause = musicControls.pause,
                        onToggleShuffle = onToggleShuffle,
                        onToggleLike = { onToggleLike(state.entry) },
                        onSkipNext = onPlayNext,
                        onSkipPrevious = onPlayPrevious,
                        onRestartTrack = { musicPlayer?.seekTo(0L) },
                        onSeekForward = musicControls.seekForward,
                        onSeekBack = musicControls.seekBack,
                        onMinimize = onMinimizePlayback,
                        onClose = onStopPlayback,
                    )
                } else {
                    PlayerScreen(
                        sessionId = state.sessionId,
                        url = state.url,
                        title = state.title,
                        playbackMode = state.playbackMode,
                        resumePositionSecs = state.resumePositionSecs,
                        positionOffsetSecs = state.positionOffsetSecs,
                        mediaDurationSecs = state.mediaDurationSecs,
                        maxBitrate = state.maxBitrate,
                        onHomeNetwork = state.onHomeNetwork,
                        subtitles = state.subtitles,
                        entry = state.entry,
                        recommendations = state.recommendations,
                        artworkUrl = artworkUrl,
                        hasNext = state.nextEntry != null,
                        nextTitle = state.nextEntry?.let { it.entry.displayTitle() },
                        nextArtworkUrl = state.nextEntry?.let(artworkUrl),
                        preloadedNext = state.preloadedNext,
                        startPaused = state.startPaused,
                        onBack = onStopPlayback,
                        onPositionUpdate = { positionSecs, durationSecs ->
                            onSavePlaybackPosition(
                                state.entry,
                                positionSecs,
                                state.mediaDurationSecs ?: durationSecs,
                            )
                        },
                        onContinue = onPlayNext,
                        onPlayRecommendation = onPlayPauseRecommendation,
                        onPreloadNext = { onPreloadNextEpisode(state.sessionId) },
                        onSeekOutsideBuffer = onSeekPlayback,
                        onPlaybackSessionExpired = { positionSecs, context ->
                            onRecoverExpiredPlaybackSession(state.sessionId, positionSecs, context)
                        },
                        onServerOffline = { context -> onServerOffline(state.sessionId, context) },
                        onPlaybackRuntimeError = onPlaybackRuntimeError,
                        onPlaybackFrozen = { positionSecs, startPaused ->
                            onPlaybackFrozen(state.entry, positionSecs, startPaused)
                        },
                        sceneFrameUrl = { secs -> sceneFrameUrl(state, secs) },
                        onPlaybackBuffering = onPlaybackBuffering,
                        onPlaybackQualityReduced = onPlaybackQualityReduced,
                        onReportProblem = onReportProblem,
                        onHoldPendingPlayback = onHoldPendingPlayback,
                        // Only for an episode of a browsable show; otherwise
                        // the pause screen shows no Seasons button.
                        onShowSeasons = if (remember(state) { showSeasonsTarget(state) != null }) {
                            onShowSeasonsFromPause
                        } else {
                            null
                        },
                    )
                }
        }

        // Rendered as an overlay sibling on top of whatever the when(state)
        // block above just showed, not instead of it — a track playing in
        // the background should stay visible/controllable no matter which
        // browse/detail screen the user is actually looking at. Never shown
        // while UiState.Player itself is the current screen (the full
        // MusicPlayerScreen already covers this exact session).
        if (minimizedPlayer != null) {
            MiniPlayerBar(
                entry = minimizedPlayer.entry,
                isPlaying = musicIsPlaying,
                artworkUrl = artworkUrl(minimizedPlayer.entry),
                onReopen = onRestoreMinimizedPlayback,
                onStop = onStopMinimizedPlayback,
                modifier = Modifier.align(Alignment.BottomEnd).padding(12.dp),
            )
        }
        if (state is UiState.Catalog && showCatalogExitConfirm) {
            ExitConfirmOverlay(
                onConfirmExit = { (context as? Activity)?.finish() },
                onDismiss = { showCatalogExitConfirm = false },
            )
        }
        testingMode?.let {
            TestingModeBanner(
                remainingSeconds = it.remainingSeconds,
                modifier = Modifier.align(Alignment.TopCenter),
            )
        }
    }
}

@Composable
private fun TestingModeBanner(remainingSeconds: Long, modifier: Modifier = Modifier) {
    val minutes = remainingSeconds / 60
    val seconds = remainingSeconds % 60
    Box(
        modifier = modifier
            .fillMaxWidth()
            .background(SwarmError)
            .padding(vertical = 8.dp, horizontal = 24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = "TESTING MODE • pairing 00000000 • %d:%02d remaining".format(minutes, seconds),
            color = SwarmText,
            fontSize = 18.sp,
            fontWeight = FontWeight.ExtraBold,
        )
    }
}

@Composable
private fun KeepScreenAwakeWhile(enabled: Boolean) {
    val activity = LocalContext.current as? Activity
    DisposableEffect(activity, enabled) {
        if (enabled) {
            activity?.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
        onDispose {
            if (enabled) {
                activity?.window?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
        }
    }
}

/**
 * [onSongEnded] starts the next song, if it is *not* already queued as a
 * playlist item: a queued one crosses over via onMediaItemTransition without
 * ever ending the player.
 */
@androidx.annotation.OptIn(UnstableApi::class)
internal fun buildMusicPlayer(context: Context, onSongEnded: () -> Unit = {}): ExoPlayer =
    ExoPlayer.Builder(context)
        .setMediaSourceFactory(serverOfflineMediaSourceFactory(context))
        .buildWithAudioFocus(C.AUDIO_CONTENT_TYPE_MUSIC)
        .also { it.onEndedWhenHeard(onSongEnded) }
