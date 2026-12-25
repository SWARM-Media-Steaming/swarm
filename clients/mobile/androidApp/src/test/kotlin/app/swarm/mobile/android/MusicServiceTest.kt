package app.swarm.mobile.android

import android.media.MediaMetadata
import android.media.session.MediaSession
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.playback.MusicEngine
import app.swarm.mobile.playback.MusicService
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.test.assertContains
import kotlin.test.assertEquals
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
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowMediaSession

/** Keeps what the system is told about a song. Any app allowed to read notifications can see all of it. */
@Implements(MediaSession::class)
class PublishedSongs : ShadowMediaSession() {
    @Implementation
    fun setMetadata(metadata: MediaMetadata?) {
        metadata?.keySet()?.forEach { key -> metadata.getText(key)?.let { texts += it.toString() } }
    }

    companion object {
        val texts = mutableListOf<String>()
    }
}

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

    /** The address holds the secret that keeps other apps out of the local proxy. */
    @Test
    @Config(shadows = [PublishedSongs::class])
    fun `other apps are told which song plays but not its address, which the player still uses`() {
        PublishedSongs.texts.clear()
        ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
            val asked = CompletableFuture<String>()
            thread(isDaemon = true) { server.accept().use { asked.complete(it.getInputStream().bufferedReader().readLine()) } }
            fun at(id: String) = song(id).copy(url = "http://127.0.0.1:${server.localPort}/5ec2e7/$id")

            music.load(at("hum"), startMs = 0, play = true)
            music.queueNext(at("buzz"))
            shadowOf(Looper.getMainLooper()).idle()

            assertContains(asked.get(30, TimeUnit.SECONDS), "/5ec2e7/hum")
            assertContains(PublishedSongs.texts, "hum")
            assertEquals(emptyList(), PublishedSongs.texts.filter { "5ec2e7" in it })
        }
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
