/**
 * Parental content controls — Room-backed via
 * [app.swarm.tv.app.data.db.KidModeSettingsEntity] (singleton row, same
 * pattern as [AndroidAppSettingsStore]). The PIN gates *managing* this
 * feature (opening this section in Settings to view/edit/turn it off), not
 * a session-level unlock exposed anywhere else in the app — once enabled,
 * content restriction just applies everywhere content is browsable until
 * someone re-enters the PIN here to change it.
 */
package app.swarm.tv.app.data

import android.content.Context
import app.swarm.tv.app.data.db.AppDatabase
import app.swarm.tv.app.data.db.KidModeSettingsEntity
import app.swarm.tv.core.peer.MediaKind
import java.security.SecureRandom
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.withContext

private fun randomSalt(): String {
    val bytes = ByteArray(16)
    SecureRandom().nextBytes(bytes)
    return bytes.joinToString("") { "%02x".format(it) }
}

class AndroidKidModeStore(context: Context) {
    private val dao = AppDatabase.getInstance(context).kidModeDao()

    suspend fun get(): KidModeSettings? = withContext(Dispatchers.IO) { dao.get()?.toDomain() }

    fun observe() = dao.observe().map { it?.toDomain() }

    /** Turns Kid Mode on (or fully replaces an existing PIN + rule set) — [pin] is hashed with a freshly generated salt, never stored as-is. */
    suspend fun enable(
        pin: String,
        allowedKinds: Set<MediaKind>,
        allowedGenres: Set<String>?,
        maxMovieRating: String?,
        maxTvRating: String?,
    ) = withContext(Dispatchers.IO) {
        val salt = randomSalt()
        dao.upsert(
            KidModeSettingsEntity(
                enabled = true,
                pinHash = hashPin(pin, salt),
                pinSalt = salt,
                allowedKinds = allowedKinds.joinToString(",") { it.name },
                allowedGenres = allowedGenres?.joinToString(","),
                maxMovieRating = maxMovieRating,
                maxTvRating = maxTvRating,
            ),
        )
    }

    /** Edits the content rules on an already-enabled Kid Mode, keeping the existing PIN untouched. No-op if Kid Mode isn't enabled yet. */
    suspend fun updateRules(
        allowedKinds: Set<MediaKind>,
        allowedGenres: Set<String>?,
        maxMovieRating: String?,
        maxTvRating: String?,
    ) = withContext(Dispatchers.IO) {
        val current = dao.get() ?: return@withContext
        dao.upsert(
            current.copy(
                allowedKinds = allowedKinds.joinToString(",") { it.name },
                allowedGenres = allowedGenres?.joinToString(","),
                maxMovieRating = maxMovieRating,
                maxTvRating = maxTvRating,
            ),
        )
    }

    suspend fun disable() = withContext(Dispatchers.IO) { dao.clear() }

    /** Restores an exact pre-test snapshot, including its existing salted PIN hash. */
    internal suspend fun restoreSnapshotForTesting(settings: KidModeSettings?) = withContext(Dispatchers.IO) {
        if (settings == null) {
            dao.clear()
        } else {
            dao.upsert(
                KidModeSettingsEntity(
                    enabled = settings.enabled,
                    pinHash = settings.pinHash,
                    pinSalt = settings.pinSalt,
                    allowedKinds = settings.allowedKinds.joinToString(",") { it.name },
                    allowedGenres = settings.allowedGenres?.joinToString(","),
                    maxMovieRating = settings.maxMovieRating,
                    maxTvRating = settings.maxTvRating,
                ),
            )
        }
    }
}

private fun KidModeSettingsEntity.toDomain() = KidModeSettings(
    enabled = enabled,
    pinHash = pinHash,
    pinSalt = pinSalt,
    allowedKinds = allowedKinds.split(",").filter { it.isNotEmpty() }.mapNotNull { runCatching { MediaKind.valueOf(it) }.getOrNull() }.toSet(),
    allowedGenres = allowedGenres?.split(",")?.filter { it.isNotEmpty() }?.toSet(),
    maxMovieRating = maxMovieRating,
    maxTvRating = maxTvRating,
)
