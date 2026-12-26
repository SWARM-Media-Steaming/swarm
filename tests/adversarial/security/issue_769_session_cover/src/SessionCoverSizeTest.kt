package app.swarm.tv.app

import android.app.Application
import android.graphics.Bitmap
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.media3.common.MediaItem
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.core.app.ApplicationProvider
import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.nio.ByteBuffer
import java.time.Duration
import java.util.zip.CRC32
import java.util.zip.DeflaterOutputStream
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okio.Buffer
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowMediaSession

/** Covers are asked for 320 wide. This is far more than any picture the system shows needs. */
private const val LARGEST_SIDE = 2_048

/** Measures every picture the app hands to the system. */
@Implements(MediaSession::class)
class MeasuredSession : ShadowMediaSession() {
    @Implementation
    fun setQueue(queue: MutableList<MediaSession.QueueItem>?) {
        queue?.forEach { item -> item.description.iconBitmap?.let(::measure) }
    }

    @Implementation
    fun setMetadata(metadata: MediaMetadata?) {
        metadata?.keySet()?.forEach { key -> runCatching { metadata.getBitmap(key) }.getOrNull()?.let(::measure) }
    }

    private fun measure(picture: Bitmap) {
        pictures++
        // Stops here, before the test itself runs out of memory copying it.
        if (maxOf(picture.width, picture.height) > LARGEST_SIDE) {
            throw AssertionError(
                "the system was given a ${picture.width}x${picture.height} cover, " +
                    "${picture.allocationByteCount / 1_048_576} MB in memory",
            )
        }
    }

    companion object {
        var pictures = 0
    }
}

/**
 * Issue #769: "Keep the state, position, title and artwork current." A cover is
 * whatever file the media server has: one it cannot resize is passed on as it
 * is. A picture of a few kilobytes can unpack to hundreds of megabytes, so its
 * size in bytes says nothing about what it costs a TV to show it.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class, shadows = [MeasuredSession::class])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SessionCoverSizeTest {
    private val application = ApplicationProvider.getApplicationContext<Application>()

    /** Publishes a playing song with this cover, and says how many pictures reached the system. */
    private fun publish(cover: ByteArray): Int {
        MeasuredSession.pictures = 0
        val server = MockWebServer().apply { enqueue(MockResponse().setBody(Buffer().write(cover))); start() }
        val activity = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val player = ExoPlayer.Builder(application).build()
        try {
            val song = NowPlaying("Song", "Artist", null, server.url("/cover").toString())
            val nothing = PlaybackControls({}, {}, {}, {}, {}, {})
            player.setMediaItem(MediaItem.fromUri("http://127.0.0.1:1/song"))
            activity.get().setContent { PublishPlaybackSession(player, song, nothing) }
            // Up to 20 seconds for the picture; one that is refused never comes, which 3 seconds shows.
            val end = System.nanoTime() + 20_000_000_000L
            var fetched = 0L
            while (MeasuredSession.pictures == 0 && System.nanoTime() < end) {
                if (fetched == 0L && server.requestCount > 0) fetched = System.nanoTime()
                if (fetched != 0L && System.nanoTime() - fetched > 3_000_000_000L) break
                shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(50))
                Thread.sleep(10)
            }
            check(server.requestCount > 0) { "the cover was never fetched" }
            return MeasuredSession.pictures
        } finally {
            activity.pause().stop().destroy()
            player.release()
            server.shutdown()
        }
    }

    @Test
    fun `a small file that unpacks to a huge picture is not handed to the system at full size`() {
        assertTrue("an ordinary cover was not shown", publish(blankPicture(320)) > 0)

        val huge = blankPicture(6_000)
        assertTrue("the file must pass for an ordinary cover", huge.size < 512 * 1024)
        publish(huge)
    }

    /** A black and white PNG with nothing on it. */
    private fun blankPicture(side: Int): ByteArray {
        val file = ByteArrayOutputStream()
        val out = DataOutputStream(file)
        fun chunk(type: String, body: ByteArray) {
            val typed = type.toByteArray() + body
            out.writeInt(body.size)
            out.write(typed)
            out.writeInt(CRC32().apply { update(typed) }.value.toInt())
        }
        out.write(byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A))
        chunk("IHDR", ByteBuffer.allocate(13).putInt(side).putInt(side).put(byteArrayOf(1, 0, 0, 0, 0)).array())
        val rows = ByteArrayOutputStream()
        DeflaterOutputStream(rows).use { packed -> repeat(side) { packed.write(ByteArray(1 + (side + 7) / 8)) } }
        chunk("IDAT", rows.toByteArray())
        chunk("IEND", ByteArray(0))
        return file.toByteArray()
    }
}
