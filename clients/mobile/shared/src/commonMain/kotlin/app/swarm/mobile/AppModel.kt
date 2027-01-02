/**
 * The whole app without its screens. One of these lives as long as the
 * process, so rotation and other screen changes never touch it.
 */
package app.swarm.mobile

import app.swarm.mobile.connect.AddRequest
import app.swarm.mobile.connect.HomeServerUpgrade
import app.swarm.mobile.connect.ServerAdder
import app.swarm.mobile.connect.Servers
import app.swarm.mobile.connect.address
import app.swarm.mobile.connect.onThisNetwork
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.library.Card
import app.swarm.mobile.library.Library
import app.swarm.mobile.playback.MusicPlayer
import app.swarm.mobile.playback.Negotiator
import app.swarm.mobile.playback.VideoPlayer
import app.swarm.mobile.platform.NetworkState
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.report.ProblemReporter
import app.swarm.tv.app.data.applyKidMode
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/**
 * How long loading waits to hear from the SWARM service first. Long enough to
 * learn a server's address away from home; short enough that a home network
 * keeps working well while the service is down.
 */
private const val SERVICE_HEAD_START_MS = 4_000L

/** Coming back sooner than this shows what was there without asking again. */
private const val FRESH_MS = 60_000L

class AppModel(
    val platform: Platform,
    /** Runs on the main thread. */
    private val scope: CoroutineScope,
    background: CoroutineDispatcher,
) {
    val saved = SavedState(platform.store)
    val notices = Notices()
    val navigator = Navigator()
    val kidMode = KidMode(saved, notices)
    val servers = Servers(platform, saved, notices, scope)
    val library = Library(platform, saved, servers, notices, scope, background)
    val adder = ServerAdder(platform, saved, notices, scope, servers.nearby, ::onServerAdded)
    val reporter = ProblemReporter(
        platform, saved, servers, library, notices, scope, background,
        deviceName = { adder.deviceName },
        screen = { if (video.state.value != null) "VideoPlayer" else navigator.top.toString().substringBefore('(') },
    )
    private val negotiator = Negotiator(platform, saved, library, servers, reporter, scope)
    val music = MusicPlayer(platform.music, library, negotiator, notices, scope, onStarting = { video.close() })
    val video: VideoPlayer = VideoPlayer(platform.video, saved, library, negotiator, notices, scope, onStarting = { music.close() })

    /** Warn that servers away from home may be out of reach on this mobile network. */
    val remoteMayFail: StateFlow<Boolean> = combine(platform.network.state, platform.servers.remoteMayFail) { network, mayFail ->
        network.mobileData && mayFail
    }.stateIn(scope, SharingStarted.Eagerly, false)

    /** Whether the system's Back does something here rather than leaving the app. */
    val canGoBack: StateFlow<Boolean> =
        combine(video.state, servers.none, adder.state, navigator.pages) { video, none, adding, pages ->
            video != null || if (none) adding != null else pages != listOf(Page.Root(Tab.MOVIES))
        }.stateIn(scope, SharingStarted.Eagerly, false)

    private val inFront = MutableStateFlow(false)
    val onScreen: StateFlow<Boolean> = inFront.asStateFlow()
    private var foreground by inFront::value
    private var refreshing: Job? = null
    private var loadedAt: Long? = null

    /** Where each server was reached last, to notice one appearing on this network. */
    private var routes = emptyMap<String, String?>()

    init {
        scope.launch { platform.network.state.drop(1).collect(::onNetwork) }
        scope.launch { servers.usable.collect(::onRoutes) }
        scope.launch { saved.kidMode.flow.drop(1).collect { stopWhatKidModeHides() } }
        scope.launch { music.state.collect { if (it == null) navigator.close(Page.NowPlaying) } }
        scope.launch { library.showStored(servers.usableNow()) }
        val upgrade = HomeServerUpgrade(
            platform, saved, servers, adder, library,
            inFront = { foreground },
            quiet = { video.state.value == null && music.state.value == null },
            onUpgraded = ::refresh,
        )
        scope.launch { upgrade.run() }
    }

    fun enterForeground() {
        if (foreground) return
        foreground = true
        lookAround()
        val age = loadedAt?.let { platform.now() - it }
        if (age == null || age > FRESH_MS || servers.problems.value.isNotEmpty()) refresh() else follow()
        if (servers.none.value) scope.launch { adder.checkDemo() }
    }

    /** Video stops here and keeps its position; music carries on. */
    fun enterBackground() {
        foreground = false
        video.close()
        library.stopFollowing()
        platform.discovery.stop()
    }

    /** Discovery only means something on a network that can have a server on it. */
    private fun lookAround() {
        val network = platform.network.state.value
        if (foreground && network.online && !network.mobileData) platform.discovery.start() else platform.discovery.stop()
    }

    private var network: NetworkState = platform.network.state.value

    private suspend fun onNetwork(now: NetworkState) {
        val before = network
        network = now
        if (now.id == before.id && now.online == before.online && now.mobileData == before.mobileData) return
        // Discovery results and open connections belong to the network that just went away.
        platform.discovery.stop()
        platform.servers.dropConnections()
        lookAround()
        if (now.mobileData && !before.mobileData && !saved.data.value.originalOnMobileData) video.fitToNetwork()
        if (foreground || music.state.value != null) refresh()
    }

    private suspend fun onRoutes(usable: List<SwarmDevice>) {
        val now = usable.associate { it.deviceId to it.address }
        val cameHome = usable.filter { it.onThisNetwork && it.deviceId in routes && routes[it.deviceId] != it.address }
        routes = now
        cameHome.forEach { platform.servers.preferDirect(it.deviceId) }
        val unreachable = usable.any { it.onThisNetwork && servers.failureOf(it) != null }
        if (foreground && (cameHome.isNotEmpty() || unreachable) && refreshing?.isActive != true) refresh()
    }

    /** Asks the service and every server again. Also what "Try again" does. */
    fun refresh() {
        refreshing?.cancel()
        refreshing = scope.launch {
            val service = scope.launch { servers.connectToService() }
            withTimeoutOrNull(SERVICE_HEAD_START_MS) { service.join() }
            var devices = servers.usableNow()
            library.load(devices)
            service.join()
            // The service's answer can name servers, or places to find them, that weren't known yet.
            if (servers.usableNow().map(::place) != devices.map(::place)) {
                devices = servers.usableNow()
                library.load(devices)
            } else {
                servers.noteLoaded(devices, devices.filter { servers.failureOf(it) != null })
            }
            loadedAt = platform.now()
            devices.filter { servers.failureOf(it) == ConnectionFailure.NETWORK_BLOCKED }
                .forEach { reporter.automaticOnce(it, "This network blocked the connection to the server.") }
            follow()
            reporter.sync()
        }
    }

    private fun place(server: SwarmDevice) = server.deviceId to server.address

    private fun follow() {
        if (foreground) library.follow(servers.usableNow(), onRecovered = ::refresh)
    }

    private fun onServerAdded(entries: List<MergedEntry>?) {
        entries?.let(library::use)
        navigator.switchTo(Tab.MOVIES)
        refresh()
    }

    fun addServer(request: AddRequest) = adder.start(request)

    fun removeServer(fingerprint: String) {
        scope.launch { if (servers.remove(fingerprint)) refresh() }
    }

    fun renameDevice(name: String) {
        saved.deviceName.value = name.trim()
        notices.show("Device name saved.", NoticeKind.SUCCESS)
    }

    fun open(card: Card) = navigator.open(
        when (card) {
            is Card.Movie -> Page.Movie(card.entry.fingerprint)
            is Card.Show -> Page.Show(card.show.show)
            is Card.Artist -> Page.Artist(card.artist.artist)
        },
    )

    /** Plays a title the way its kind is played. */
    fun play(entry: MergedEntry, fromStart: Boolean = false) {
        if (entry.entry.kind == MediaKind.TRACK) {
            music.play(entry)
            navigator.open(Page.NowPlaying)
        } else {
            video.play(entry, fromStart)
        }
    }

    private fun stopWhatKidModeHides() {
        val allowed = applyKidMode(
            listOfNotNull(video.state.value?.entry, music.state.value?.entry),
            saved.kidMode.value,
        )
        if (video.state.value?.entry !in allowed) video.close()
        if (music.state.value?.entry !in allowed) music.close()
    }

    /** False when the app should close. */
    fun back(): Boolean = when {
        video.state.value != null -> {
            video.close()
            true
        }
        servers.none.value -> (adder.state.value != null).also { adder.cancel() }
        else -> {
            if (navigator.top == Page.AddServer) adder.cancel()
            navigator.back()
        }
    }
}
