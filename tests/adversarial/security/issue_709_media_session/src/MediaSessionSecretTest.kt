package app.swarm.mobile.android

import android.media.MediaMetadata
import android.media.session.MediaSession
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import app.swarm.mobile.platform.PlayerItem
import app.swarm.mobile.playback.MusicEngine
import app.swarm.mobile.playback.MusicService
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import kotlin.test.assertContains
import kotlin.test.assertEquals
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowMediaSession

private const val SECRET = "5ec2e7c0de"

/** Keeps what the app tells the system about the song. Apps with notification access can read all of it. */
@Implements(MediaSession::class)
class PublishedSession : ShadowMediaSession() {
    @Implementation
    fun setMetadata(metadata: MediaMetadata?) {
        metadata?.keySet()?.forEach { key -> metadata.getText(key)?.let { published += key to it.toString() } }
    }

    companion object {
        val published = mutableListOf<Pair<String, String>>()
    }
}

/**
 * Issue #709: "The local playback proxy listens on `127.0.0.1` only and
 * requires a random per-launch secret in its URLs, because other apps on a
 * phone can reach it."
 */
@RunWith(RobolectricTestRunner::class)
@Config(shadows = [PublishedSession::class])
class MediaSessionSecretTest {
    @Test
    fun `what other apps can read about the playing song does not hold the proxy secret`() {
        PublishedSession.published.clear()
        val scope = MainScope()
        val music = MusicEngine(ApplicationProvider.getApplicationContext(), scope)
        PeerLoopbackProxy.start(secret = SECRET).use { proxy ->
            val url = proxy.urlFor("studio", "/media/song-hum")
            assertContains(url, SECRET)
            music.load(PlayerItem("hum", url, hls = false, maxBitrate = 1, title = "Hum"), startMs = 0, play = true)
            shadowOf(Looper.getMainLooper()).idle()
            music.stop()
            // The service owns the session and ends it.
            Robolectric.buildService(MusicService::class.java).create().destroy()
            scope.cancel()
        }
        val published = PublishedSession.published
        assertContains(published.map { it.second }, "Hum", "the song was never published")
        assertEquals(emptyList(), published.filter { SECRET in it.second }.distinct())
    }
}
