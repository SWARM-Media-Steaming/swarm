/** Kid Mode: who may change it, and what it allows. */
package app.swarm.mobile

import app.swarm.mobile.data.SavedState
import app.swarm.tv.app.data.KidModeSettings
import app.swarm.tv.app.data.hashPin
import app.swarm.tv.core.peer.MediaKind
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.coroutines.flow.StateFlow

const val PIN_LENGTH = 4

/** What a parent chose, before it is stored with the PIN. */
data class KidRules(
    val allowedKinds: Set<MediaKind> = MediaKind.entries.toSet(),
    /** Null means every genre. */
    val allowedGenres: Set<String>? = null,
    val maxMovieRating: String? = null,
    val maxTvRating: String? = null,
)

class KidMode(private val saved: SavedState, private val notices: Notices) {
    val settings: StateFlow<KidModeSettings?> = saved.kidMode.flow
    val on: Boolean get() = settings.value?.enabled == true

    fun isPin(text: String): Boolean = text.length == PIN_LENGTH && text.all { it in '0'..'9' }

    /** Always true while Kid Mode is off, when there is no PIN to ask for. */
    fun unlocks(pin: String): Boolean = settings.value?.takeIf { it.enabled }?.pinMatches(pin) ?: true

    @OptIn(ExperimentalUuidApi::class)
    fun turnOn(pin: String, rules: KidRules) {
        require(isPin(pin))
        val salt = Uuid.random().toHexString()
        saved.kidMode.value = rules.settings(hashPin(pin, salt), salt)
        notices.show("Kid Mode is on.", NoticeKind.SUCCESS)
    }

    fun changeRules(pin: String, rules: KidRules): Boolean {
        val now = settings.value ?: return false
        if (!unlocks(pin)) return false
        saved.kidMode.value = rules.settings(now.pinHash, now.pinSalt)
        notices.show("Kid Mode settings saved.", NoticeKind.SUCCESS)
        return true
    }

    fun turnOff(pin: String): Boolean {
        if (!unlocks(pin)) return false
        saved.kidMode.value = null
        notices.show("Kid Mode is off.", NoticeKind.WARNING)
        return true
    }

    private fun KidRules.settings(hash: String, salt: String) =
        KidModeSettings(true, hash, salt, allowedKinds, allowedGenres, maxMovieRating, maxTvRating)
}
