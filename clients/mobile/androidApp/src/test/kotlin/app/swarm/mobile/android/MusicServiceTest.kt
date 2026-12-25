package app.swarm.mobile.android

import androidx.test.core.app.ApplicationProvider
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.playback.MusicEngine
import app.swarm.mobile.playback.MusicService
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf

/** The real player and media session, without a server to play from. */
@RunWith(RobolectricTestRunner::class)
class MusicServiceTest {
    private val app: TestApplication = ApplicationProvider.getApplicationContext()
    private val scope = MainScope()
    private val music = MusicEngine(app, scope)

    private fun song(id: String) = PlayerItem(id, "http://127.0.0.1:1/$id", hls = false, maxBitrate = 1, title = id)

    /** Whether the service was started since this was last asked. */
    private fun serviceStarted(): Boolean {
        val started = generateSequence { shadowOf(app).nextStartedService }.map { it.component?.className }.toList()
        return MusicService::class.java.name in started
    }

    @After
    fun stop() {
        music.stop()
        scope.cancel()
    }

    /** Without its service, music is silenced soon after the app leaves the screen. */
    @Test
    fun `playing brings back a service that ended while music was paused`() {
        music.load(song("hum"), startMs = 0, play = true)
        assertTrue(serviceStarted())

        val service = Robolectric.buildService(MusicService::class.java).create().startCommand(0, 1)
        music.pause()
        service.destroy()
        serviceStarted()

        music.play()
        assertTrue(serviceStarted())
    }

    @Test
    fun `a song can be skipped or stopped while it is still loading`() {
        music.load(song("hum"), startMs = 0, play = true)
        music.stop(comingBack = true)
        music.load(song("buzz"), startMs = 0, play = true)
        music.stop()
        assertNull(music.status.value.sessionId)
    }
}
