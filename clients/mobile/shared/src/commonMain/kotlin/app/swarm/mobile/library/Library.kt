/**
 * The merged library of every server, kept up to date while the app is open,
 * and what this device's viewer has done with it: progress, likes, watchlist.
 */
package app.swarm.mobile.library

import app.swarm.mobile.NoticeKind
import app.swarm.mobile.Notices
import app.swarm.mobile.connect.Servers
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.platform.Platform
import app.swarm.tv.app.data.WatchlistKeys
import app.swarm.tv.app.data.applyKidMode
import app.swarm.tv.app.ui.screens.isWatched
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.ShowGroup
import app.swarm.tv.core.peer.LikeToggle
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.watch.WatchState
import app.swarm.tv.core.watch.stateFor
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

/** An image on a server. [cacheKey] stays the same between launches, unlike the address. */
data class Artwork(val url: String, val cacheKey: String)

enum class ArtKind(val path: String, val width: Int?) {
    POSTER("poster", 320),
    COVER("cover", 320),
    COVER_FULL("cover", null),
    SEASON("season", 320),
    STILL("backdrop", 480),
    BACKDROP("backdrop", null),
    ARTIST("artist", 320),
}

class Library(
    private val platform: Platform,
    private val saved: SavedState,
    private val servers: Servers,
    private val notices: Notices,
    private val scope: CoroutineScope,
    background: CoroutineDispatcher,
) {
    private val all = MutableStateFlow<List<MergedEntry>>(emptyList())
    private val isLoading = MutableStateFlow(false)
    private var feeds: Job? = null

    /** True until every server has answered or been given up on. */
    val loading: StateFlow<Boolean> = isLoading.asStateFlow()

    /** [loading] with nothing at all to show yet, not even a library kept from an earlier start. */
    val firstLoad: StateFlow<Boolean> = combine(all, isLoading) { entries, loading -> loading && entries.isEmpty() }
        .stateIn(scope, SharingStarted.Eagerly, false)

    /**
     * What may be shown and played. Kid Mode is applied here and nowhere
     * else, so no screen, search or queue can reach a title it hides.
     */
    val view: StateFlow<LibraryView> = combine(all, saved.kidMode.flow) { entries, kidMode ->
        LibraryView(applyKidMode(entries, kidMode))
    }.flowOn(background).stateIn(scope, SharingStarted.Eagerly, LibraryView.EMPTY)

    val quickAccess: StateFlow<QuickAccess> =
        combine(view, saved.watchStates.flow, saved.watchlist.flow, QuickAccess::of)
            .flowOn(background).stateIn(scope, SharingStarted.Eagerly, QuickAccess())

    /** Every genre there is, including those Kid Mode hides, for its own settings. */
    fun allGenres(): List<String> =
        all.value.flatMap { it.entry.genres }.distinct().sortedWith(String.CASE_INSENSITIVE_ORDER)

    /** The last known library, without waiting for any server. */
    suspend fun showStored(devices: List<SwarmDevice>) {
        if (all.value.isEmpty()) all.value = platform.servers.storedLibrary(devices)
    }

    suspend fun load(devices: List<SwarmDevice>) {
        feeds?.cancel()
        if (devices.isEmpty()) {
            all.value = emptyList()
            isLoading.value = false
            return
        }
        isLoading.value = true
        servers.noteChecking()
        try {
            val loaded = platform.servers.loadLibrary(devices) { soFar ->
                if (soFar.entries.isNotEmpty()) all.value = soFar.entries
            }
            all.value = loaded.entries
            servers.noteLoaded(devices, loaded.unreachable)
        } finally {
            isLoading.value = false
        }
    }

    fun use(entries: List<MergedEntry>) {
        all.value = entries
    }

    /**
     * Follows changes on every server until [stopFollowing] or the next
     * [load]. One that can't be reached is tried again now and then, and
     * [onRecovered] is called when it answers.
     */
    fun follow(devices: List<SwarmDevice>, onRecovered: () -> Unit) {
        feeds?.cancel()
        feeds = scope.launch {
            devices.forEach { server ->
                launch {
                    while (servers.failureOf(server) == null) {
                        // A quiet server holds this request open for about twenty seconds.
                        val change = platform.servers.nextChange(server, devices)
                        if (!change.supported) return@launch
                        change.entries?.let { all.value = it }
                        if (platform.servers.lastAttempt(server.deviceId) != null) servers.noteLost(server)
                        delay(FEED_PAUSE_MS)
                    }
                    do delay(RECOVERY_CHECK_MS) while (!platform.servers.canReach(server))
                    onRecovered()
                }
            }
        }
    }

    fun stopFollowing() {
        feeds?.cancel()
        feeds = null
    }

    /** The servers to ask for [entry], best first. */
    fun sourcesOf(entry: MergedEntry): List<SwarmDevice> {
        val usable = servers.usable.value.associateBy { it.deviceId }
        return entry.sourcesByPreference(servers::isReachable).mapNotNull(usable::get)
    }

    fun artwork(entry: MergedEntry, kind: ArtKind): Artwork? {
        val serverId = entry.sourcesByPreference(servers::isReachable)
            .firstOrNull { entry.copyOn(it).artworkEtag != null } ?: return null
        val copy = entry.copyOn(serverId)
        val size = kind.width?.let { "&w=$it" }.orEmpty()
        val path = "/art/${copy.entryKey}/${kind.path}?v=${copy.artworkEtag}$size"
        return Artwork(platform.servers.localUrl(serverId, path), "art:$serverId$path")
    }

    /** The picture that stands for [entry] in a list. */
    fun poster(entry: MergedEntry): Artwork? =
        artwork(entry, if (entry.entry.kind == MediaKind.TRACK) ArtKind.COVER else ArtKind.POSTER)

    fun watchState(entry: MergedEntry): WatchState? = saved.watchStates.value.stateFor(entry.entry)

    fun savePosition(entry: MergedEntry, positionSecs: Double, durationSecs: Double) {
        val episode = entry.entry.takeIf { it.kind == MediaKind.EPISODE }
        val before = saved.watchStates.value[entry.fingerprint]
        val state = WatchState.fromPlayback(
            positionSecs = positionSecs,
            durationSecs = durationSecs,
            // Two saves in one millisecond still have an order.
            updatedAt = maxOf(platform.now(), (before?.updatedAt ?: 0) + 1),
            showTitle = episode?.showTitle,
            season = episode?.season,
            episode = episode?.episode,
        )
        saved.watchStates.value += entry.fingerprint to state
        if (state.watched) dropFinishedFromWatchlist(entry)
    }

    private fun dropFinishedFromWatchlist(entry: MergedEntry) {
        val finished = when (entry.entry.kind) {
            MediaKind.MOVIE -> WatchlistKeys.movie(entry)
            MediaKind.EPISODE ->
                view.value.showOf(entry)?.takeIf { it.isWatched(saved.watchStates.value) }?.let(WatchlistKeys::show)
            MediaKind.TRACK -> null
        }
        if (finished != null) saved.watchlist.value -= finished
    }

    fun toggleWatchlist(movie: MergedEntry) =
        toggleWatchlist(WatchlistKeys.movie(movie), "movie", watchState(movie)?.watched == true)

    fun toggleWatchlist(show: ShowGroup) =
        toggleWatchlist(WatchlistKeys.show(show), "show", show.isWatched(saved.watchStates.value))

    private fun toggleWatchlist(key: String, what: String, watched: Boolean) {
        if (key in saved.watchlist.value) {
            saved.watchlist.value -= key
            notices.show("Removed from Watchlist.", NoticeKind.SUCCESS)
        } else if (watched) {
            notices.show("This $what is already marked watched.", NoticeKind.WARNING)
        } else {
            saved.watchlist.value += key
            notices.show("Added to Watchlist.", NoticeKind.SUCCESS)
        }
    }

    /** Shows at once; the server's own count follows when it can be told. */
    fun toggleLike(entry: MergedEntry, deviceName: String) {
        val liked = entry.fingerprint !in saved.likes.value
        saved.likes.value = if (liked) saved.likes.value + entry.fingerprint else saved.likes.value - entry.fingerprint
        val server = sourcesOf(entry).firstOrNull() ?: return
        val key = entry.copyOn(server.deviceId).entryKey
        scope.launch { platform.servers.like(server, LikeToggle(clientId, deviceName, key, liked)) }
    }

    /** What servers know this device as. One that was only ever added at home has no id from the service. */
    val clientId: String
        get() = saved.membership.value?.deviceId ?: "lan-client-${platform.device.certFingerprint.take(16)}"

    private companion object {
        const val FEED_PAUSE_MS = 250L
        const val RECOVERY_CHECK_MS = 15_000L
    }
}
