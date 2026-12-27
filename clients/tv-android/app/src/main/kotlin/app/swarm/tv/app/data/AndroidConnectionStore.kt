/**
 * Persists what [SwarmViewModel] needs to skip straight back to the
 * dashboard on a cold start instead of asking for the STUN URL/passcode
 * again every launch: the saved STUN connection (server URL, device name,
 * this device's assigned id) and its joined swarms — Room-backed, see
 * data/db/ for the schema. Plain (not encrypted) like the SharedPreferences
 * store this replaced: a swarm id/name or a STUN URL isn't a secret the
 * way the access token is — that stays in [AndroidTokenStore] regardless.
 *
 * [SwarmViewModel] keeps its own in-memory copy for the running session and
 * only writes through here, mirroring how it already treats [AndroidTokenStore].
 */
package app.swarm.tv.app.data

import android.content.Context
import android.util.Log
import app.swarm.tv.app.data.db.AppDatabase
import app.swarm.tv.app.data.db.RosterServerEntity
import app.swarm.tv.app.data.db.ServerConnectionEntity
import app.swarm.tv.app.data.db.SwarmEntity
import app.swarm.tv.app.data.db.SINGLETON_ROW_ID
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.rest.SwarmSummary
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

data class SavedConnection(
    val baseUrl: String,
    val deviceName: String,
    val deviceId: String,
    /** One per media server that approved this TV. */
    val swarms: List<SwarmSummary>,
)

/** Far more than a real server needs, and far less than the 2 MB or so at which Android can't read a row back. */
private const val MAX_SAVED_SERVER_LENGTH = 64 * 1024

class AndroidConnectionStore(context: Context) {
    private val db = AppDatabase.getInstance(context)
    private val connectionDao = db.serverConnectionDao()
    private val swarmDao = db.swarmDao()
    private val rosterDao = db.rosterServerDao()

    /**
     * The server list as last saved. It only saves time at startup, so one that
     * can't be read counts as none: it is dropped, and the service is asked
     * instead. An unreadable entry is skipped.
     */
    suspend fun servers(): List<RosterServer> = withContext(Dispatchers.IO) {
        val rows = try {
            rosterDao.list()
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            Log.w("AndroidConnectionStore", "could not read the saved server list", error)
            runCatching { rosterDao.clear() }
            emptyList()
        }
        rows.mapNotNull {
            runCatching { SwarmJson.decodeFromString(RosterServer.serializer(), it.serverJson) }.getOrNull()
        }
    }

    /** Saves what a cold start needs of [servers]. One too long to keep is left out. */
    suspend fun saveServers(servers: List<RosterServer>) = withContext(Dispatchers.IO) {
        rosterDao.replaceAll(
            servers.map { RosterServerEntity(it.fingerprint, SwarmJson.encodeToString(RosterServer.serializer(), it.forStartup())) }
                .filter { it.serverJson.length <= MAX_SAVED_SERVER_LENGTH },
        )
    }

    /** Only what finds a server's saved library and connects to it. A server writes
     * its own metadata, as much of it as it likes, so the rest is not kept. */
    private fun RosterServer.forStartup() = RosterServer(
        SwarmDevice(
            deviceId = device.deviceId,
            name = device.name,
            deviceType = device.deviceType,
            certFingerprint = device.certFingerprint,
            online = device.online,
            metadata = device.metadata.filterKeys { it == "peer_addr" },
        ),
        swarmIds,
    )

    suspend fun get(): SavedConnection? = withContext(Dispatchers.IO) {
        val connection = connectionDao.get() ?: return@withContext null
        val swarms = swarmDao.list()
        SavedConnection(
            baseUrl = connection.baseUrl,
            deviceName = connection.deviceName,
            deviceId = connection.deviceId,
            swarms = swarms.map { SwarmSummary(id = it.id, name = it.name) },
        )
    }

    /** First-time save right after a successful passcode registration. */
    suspend fun saveNewConnection(baseUrl: String, deviceName: String, deviceId: String, swarm: SwarmSummary) =
        withContext(Dispatchers.IO) {
            connectionDao.upsert(
                ServerConnectionEntity(baseUrl = baseUrl, deviceName = deviceName, deviceId = deviceId, updatedAt = System.currentTimeMillis()),
            )
            swarmDao.replaceAll(listOf(swarm).toEntities())
            rosterDao.clear()
        }

    /** Replaces the saved list after a server was added or removed. */
    suspend fun updateSwarms(swarms: List<SwarmSummary>) = withContext(Dispatchers.IO) {
        swarmDao.replaceAll(swarms.toEntities())
    }

    /** Config-page edit: where this device connects next. Takes effect on the next connection attempt — doesn't touch anything already in flight. */
    suspend fun updateBaseUrl(baseUrl: String) = withContext(Dispatchers.IO) {
        val existing = connectionDao.get() ?: return@withContext
        connectionDao.upsert(existing.copy(baseUrl = baseUrl, updatedAt = System.currentTimeMillis()))
    }

    /**
     * Config-page edit: the locally-remembered device label only. The STUN
     * server has no endpoint to rename an already-registered device's
     * `name` field (`PATCH .../metadata` covers the separate free-form
     * metadata bag, not this), so this intentionally does not call the
     * server — it takes effect the next time this device registers fresh.
     */
    suspend fun updateDeviceName(name: String) = withContext(Dispatchers.IO) {
        connectionDao.renameDevice(name)
    }

    /** Forgets the saved connection entirely — cascades to every swarm row via the FK. */
    suspend fun clear() = withContext(Dispatchers.IO) {
        connectionDao.clear()
        rosterDao.clear()
    }

    /** Every swarm is in use at once. `is_active` is only still written so
     * that going back to an earlier app version finds one selected. */
    private fun List<SwarmSummary>.toEntities() = mapIndexed { index, swarm ->
        SwarmEntity(id = swarm.id, connectionId = SINGLETON_ROW_ID, name = swarm.name, isActive = index == 0)
    }
}
