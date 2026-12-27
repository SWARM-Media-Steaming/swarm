package app.swarm.tv.app.data.db

import androidx.room.Dao
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.Query
import androidx.room.Transaction
import kotlinx.coroutines.flow.Flow

@Dao
interface ServerConnectionDao {
    @Query("SELECT * FROM server_connection WHERE id = $SINGLETON_ROW_ID")
    suspend fun get(): ServerConnectionEntity?

    @Query("SELECT * FROM server_connection WHERE id = $SINGLETON_ROW_ID")
    fun observe(): Flow<ServerConnectionEntity?>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: ServerConnectionEntity)

    /** Renames the saved connection's device-name column in place — used by the config page's edit field. No-op if nothing is saved yet. */
    @Query("UPDATE server_connection SET device_name = :name WHERE id = $SINGLETON_ROW_ID")
    suspend fun renameDevice(name: String)

    @Query("DELETE FROM server_connection")
    suspend fun clear()
}

@Dao
interface SwarmDao {
    @Query("SELECT * FROM swarm WHERE connection_id = $SINGLETON_ROW_ID ORDER BY name")
    suspend fun list(): List<SwarmEntity>

    @Query("SELECT * FROM swarm WHERE connection_id = $SINGLETON_ROW_ID ORDER BY name")
    fun observe(): Flow<List<SwarmEntity>>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsertAll(swarms: List<SwarmEntity>)

    @Query("DELETE FROM swarm WHERE id = :swarmId")
    suspend fun delete(swarmId: String)

    /** Replaces the whole joined-swarms set for the one saved connection — used after a server is added or removed. */
    @Transaction
    suspend fun replaceAll(swarms: List<SwarmEntity>) {
        clearAll()
        upsertAll(swarms)
    }

    @Query("DELETE FROM swarm WHERE connection_id = $SINGLETON_ROW_ID")
    suspend fun clearAll()
}

@Dao
interface AppSettingsDao {
    @Query("SELECT * FROM app_settings WHERE id = $SINGLETON_ROW_ID")
    suspend fun get(): AppSettingsEntity?

    @Query("SELECT * FROM app_settings WHERE id = $SINGLETON_ROW_ID")
    fun observe(): Flow<AppSettingsEntity?>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: AppSettingsEntity)
}

@Dao
interface KidModeDao {
    @Query("SELECT * FROM kid_mode_settings WHERE id = $SINGLETON_ROW_ID")
    suspend fun get(): KidModeSettingsEntity?

    @Query("SELECT * FROM kid_mode_settings WHERE id = $SINGLETON_ROW_ID")
    fun observe(): Flow<KidModeSettingsEntity?>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: KidModeSettingsEntity)

    @Query("DELETE FROM kid_mode_settings")
    suspend fun clear()
}

@Dao
interface LocalServerConnectionDao {
    @Query("SELECT * FROM local_server_connection ORDER BY last_connected_at DESC")
    suspend fun list(): List<LocalServerConnectionEntity>

    @Query("SELECT * FROM local_server_connection ORDER BY last_connected_at DESC LIMIT 1")
    suspend fun mostRecent(): LocalServerConnectionEntity?

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: LocalServerConnectionEntity)

    @Query("DELETE FROM local_server_connection WHERE cert_fingerprint = :fingerprint")
    suspend fun delete(fingerprint: String)
}

@Dao
interface ClientNotificationDao {
    @Query("SELECT * FROM client_notification WHERE dismissed = 0 ORDER BY resolved_at DESC")
    fun observeActive(): Flow<List<ClientNotificationEntity>>

    @Insert(onConflict = OnConflictStrategy.IGNORE)
    suspend fun insert(entity: ClientNotificationEntity): Long

    @Query("UPDATE client_notification SET dismissed = 1 WHERE key = :key")
    suspend fun dismiss(key: String)
}

@Dao
interface RosterServerDao {
    @Query("SELECT * FROM roster_server ORDER BY rowid")
    suspend fun list(): List<RosterServerEntity>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun insertAll(servers: List<RosterServerEntity>)

    @Query("DELETE FROM roster_server")
    suspend fun clear()

    @Transaction
    suspend fun replaceAll(servers: List<RosterServerEntity>) {
        clear()
        insertAll(servers)
    }
}
