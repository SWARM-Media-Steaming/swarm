package app.swarm.tv.app

import android.media.AudioManager
import java.time.Duration
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowAudioManager
import org.robolectric.shadows.ShadowSystemClock

/**
 * Issue #691: "The tests above pass, along with the existing Fire TV unit
 * tests." On a busy machine the test thread is held up between seeing a focus
 * request and acting on it, while the players' own threads carry on. Here it
 * always is, by [HELD_UP_MS], so a test that has to win that race fails every
 * time instead of now and then. A minute-long preview must outlast it.
 */
@Implements(AudioManager::class)
class BusyAudioManager : ShadowAudioManager() {
    override fun getLastAudioFocusRequest(): AudioFocusRequest? {
        val request = super.getLastAudioFocusRequest()
        if (request != null && request !== seen) {
            seen = request
            repeat(HELD_UP_MS / STEP_MS) {
                ShadowSystemClock.advanceBy(Duration.ofMillis(STEP_MS.toLong()))
                Thread.sleep(STEP_MS.toLong())
            }
        }
        return request
    }

    private var seen: AudioFocusRequest? = null

    private companion object {
        const val HELD_UP_MS = 500
        const val STEP_MS = 10
    }
}
