/** What the app remembers between launches, as JSON in a [KeyValueStore]. */
package app.swarm.mobile.data

import app.swarm.mobile.platform.KeyValueStore
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.rest.SwarmSummary
import app.swarm.tv.core.watch.WatchState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.SetSerializer
import kotlinx.serialization.builtins.nullable
import kotlinx.serialization.builtins.serializer

/** One remembered value that screens can follow. A value that can't be read starts over. */
class Saved<T>(
    private val store: KeyValueStore,
    private val key: String,
    private val serializer: KSerializer<T>,
    private val default: T,
) {
    private val current = MutableStateFlow(load())
    val flow: StateFlow<T> = current.asStateFlow()

    var value: T
        get() = current.value
        set(next) {
            if (next == current.value) return
            current.value = next
            store.set(key, if (next == default) null else SwarmJson.encodeToString(serializer, next))
        }

    private fun load(): T =
        store.get(key)?.let { runCatching { SwarmJson.decodeFromString(serializer, it) }.getOrNull() } ?: default
}

/** This device's place on the SWARM service. The access token is kept apart, encrypted. */
@Serializable
data class Membership(val deviceId: String, val swarms: List<SwarmSummary>)

/** A server that took this device off its list, kept so its owner can see why it is gone. */
@Serializable
data class RevokedServer(val fingerprint: String, val name: String)

/** A problem this device reported that the server's owner has since resolved. */
@Serializable
data class ResolvedProblem(
    val serverFingerprint: String,
    val serverId: String,
    val serverName: String,
    val id: Long,
    val title: String?,
    val message: String,
    val comments: String?,
    val resolvedAtMs: Long,
    val dismissed: Boolean = false,
) {
    val key: String get() = "$serverFingerprint:$id"
}

@Serializable
data class DataSettings(
    /** Play the original quality on mobile data instead of a smaller copy. */
    val originalOnMobileData: Boolean = false,
)

private const val MAX_RESOLVED_PROBLEMS = 100

class SavedState(store: KeyValueStore) {
    val membership = Saved(store, "membership", Membership.serializer().nullable, null)
    /** The service's last answer, so a cold start away from it still knows every server. */
    val roster = Saved(store, "roster", ListSerializer(RosterServer.serializer()), emptyList())
    val deviceName = Saved(store, "device_name", String.serializer(), "")
    val homeServers = Saved(store, "home_servers", ListSerializer(LanServer.serializer()), emptyList())
    val hiddenServers = Saved(store, "hidden_servers", SetSerializer(String.serializer()), emptySet())
    val revokedServers = Saved(store, "revoked_servers", ListSerializer(RevokedServer.serializer()), emptyList())
    val watchStates = Saved(store, "watch_states", MapSerializer(String.serializer(), WatchState.serializer()), emptyMap())
    val watchlist = Saved(store, "watchlist", SetSerializer(String.serializer()), emptySet())
    val likes = Saved(store, "likes", SetSerializer(String.serializer()), emptySet())
    /** The audio language last chosen for each show, by its name. */
    val audioLanguages =
        Saved(store, "audio_languages", MapSerializer(String.serializer(), String.serializer()), emptyMap())
    val kidMode = Saved(store, "kid_mode", KidModeSettings.serializer().nullable, null)
    val data = Saved(store, "data", DataSettings.serializer(), DataSettings())
    val resolvedProblems = Saved(store, "resolved_problems", ListSerializer(ResolvedProblem.serializer()), emptyList())

    /** Returns true the first time a resolved problem is seen. */
    fun addResolvedProblem(problem: ResolvedProblem): Boolean {
        if (resolvedProblems.value.any { it.key == problem.key }) return false
        resolvedProblems.value = (listOf(problem) + resolvedProblems.value).take(MAX_RESOLVED_PROBLEMS)
        return true
    }
}
