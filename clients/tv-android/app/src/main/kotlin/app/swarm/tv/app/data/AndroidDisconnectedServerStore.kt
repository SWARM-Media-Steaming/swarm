package app.swarm.tv.app.data

import android.content.Context
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private const val PREFS_NAME = "swarm_disconnected_servers"
private const val DISCONNECTED_KEY = "disconnected_servers"
private const val REMOVED_KEY = "removed_servers"

/** The choices this TV's user made about individual servers, by certificate fingerprint. */
class AndroidDisconnectedServerStore(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    /** Servers switched off on this TV but kept in My Servers. */
    suspend fun loadDisconnected(): Set<String> = withContext(Dispatchers.IO) {
        migrate()
        read(DISCONNECTED_KEY)
    }

    suspend fun setDisconnected(fingerprint: String, disconnected: Boolean) = withContext(Dispatchers.IO) {
        migrate()
        write(DISCONNECTED_KEY, fingerprint, disconnected)
    }

    /** Servers removed from this TV that its device lists still name. */
    suspend fun loadRemoved(): Set<String> = withContext(Dispatchers.IO) { read(REMOVED_KEY) }

    suspend fun setRemoved(fingerprint: String, removed: Boolean) = withContext(Dispatchers.IO) {
        write(REMOVED_KEY, fingerprint, removed)
    }

    private fun read(key: String): Set<String> = prefs.getStringSet(key, emptySet()).orEmpty().toSet()

    @Synchronized
    private fun write(key: String, fingerprint: String, present: Boolean) {
        val current = read(key)
        prefs.edit().putStringSet(key, if (present) current + fingerprint else current - fingerprint).apply()
    }

    /** Earlier versions kept one set per swarm. */
    @Synchronized
    private fun migrate() {
        if (prefs.contains(DISCONNECTED_KEY)) return
        val saved = prefs.all
        val edit = prefs.edit().putStringSet(DISCONNECTED_KEY, disconnectedServersFromSwarms(saved))
        saved.keys.filter { it != REMOVED_KEY }.forEach(edit::remove)
        edit.apply()
    }
}

/**
 * The servers an earlier version had disconnected in any swarm. Sets saved
 * while no swarm was open never outlived the app, so they don't count.
 */
internal fun disconnectedServersFromSwarms(saved: Map<String, *>): Set<String> =
    saved
        .filterKeys { it != REMOVED_KEY && it != "lan" && it != "connection-setup" }
        .values
        .filterIsInstance<Set<*>>()
        .flatMapTo(linkedSetOf()) { it.filterIsInstance<String>() }
