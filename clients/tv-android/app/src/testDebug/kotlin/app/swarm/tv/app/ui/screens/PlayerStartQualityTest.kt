package app.swarm.tv.app.ui.screens

import android.app.Application
import android.net.Uri
import android.os.Looper
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.TrackGroup
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.FileDataSource
import androidx.media3.exoplayer.RendererCapabilities
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.SinglePeriodTimeline
import androidx.media3.exoplayer.source.TrackGroupArray
import androidx.media3.exoplayer.source.chunk.MediaChunkIterator
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import androidx.media3.exoplayer.trackselection.TrackSelector
import androidx.media3.exoplayer.upstream.DefaultBandwidthMeter
import app.swarm.tv.core.transport.isHomeNetworkAddress
import java.net.InetAddress
import java.time.Duration
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock

/** The server's ceiling for a converted 1080p film. */
private const val CEILING_1080P = 8_192_000L

/** Issue #782: at home, converted video starts at the best quality offered. */
@RunWith(RobolectricTestRunner::class)
// A 1080p screen: the track selector leaves out renditions far larger than the display.
@Config(sdk = [34], application = Application::class, qualifiers = "w960dp-h540dp-land-xhdpi")
class PlayerStartQualityTest {
    private val context get() = RuntimeEnvironment.getApplication()

    @Test
    fun `the starting assumption follows how the server was reached`() {
        data class Case(val name: String, val dialed: String?, val ceiling: Long, val expected: Long)
        listOf(
            Case("home network", "192.168.1.20", CEILING_1080P, 16_384_000),
            Case("home network, IPv6 unique local", "fd12:3456::20", CEILING_1080P, 16_384_000),
            Case("remote, through the router", "203.0.113.9", CEILING_1080P, 2_000_000),
            Case("forwarded port", "198.51.100.4", CEILING_1080P, 2_000_000),
            Case("unknown", null, CEILING_1080P, 2_000_000),
            Case("low server limit at home", "10.0.0.5", 900_000, 1_800_000),
            Case("low server limit away", "203.0.113.9", 900_000, 900_000),
        ).forEach { case ->
            val atHome = case.dialed?.let { isHomeNetworkAddress(InetAddress.getByName(it)) } == true
            assertEquals(case.name, case.expected, initialBitrateEstimate(case.ceiling, atHome))
        }
    }

    @Test
    fun `from 1080p and 360p, home starts at 1080p and remote at 360p`() {
        assertEquals(1080, Playback(onHomeNetwork = true).pickedHeight())
        assertEquals(360, Playback(onHomeNetwork = false).pickedHeight())
    }

    @Test
    fun `slow downloads at home still switch down to 360p`() {
        val playback = Playback(onHomeNetwork = true)
        assertEquals(1080, playback.pickedHeight())

        // One segment arriving at 1 Mbps.
        playback.download(bytes = 600_000, seconds = 5)

        assertEquals(360, playback.pickedHeight(bufferedSecs = 4))
    }

    /** The player's real bandwidth meter and track selector, offered the pair a home server offers. */
    private inner class Playback(onHomeNetwork: Boolean) {
        private val meter: DefaultBandwidthMeter = playbackBandwidthMeter(context, CEILING_1080P, onHomeNetwork)
        private val selection: ExoTrackSelection

        init {
            // Lets the meter hear which network it is on before anything is measured.
            shadowOf(Looper.getMainLooper()).idle()
            val selector = playbackTrackSelector(context)
            selector.init(TrackSelector.InvalidationListener {}, meter)
            // A playlist advertises about a tenth more than the ceiling.
            val pair = TrackGroup(video(1920, 1080, 9_000_000), video(640, 360, 900_000))
            val timeline = SinglePeriodTimeline(
                60_000_000L, true, false, false, null, MediaItem.fromUri("http://127.0.0.1/master.m3u8"),
            )
            selection = selector.selectTracks(
                arrayOf<RendererCapabilities>(VideoRenderer),
                TrackGroupArray(pair),
                MediaSource.MediaPeriodId(timeline.getUidOfPeriod(0)),
                timeline,
            ).selections.single() as ExoTrackSelection
        }

        fun pickedHeight(bufferedSecs: Long = 0): Int {
            selection.updateSelectedTrack(
                0L,
                bufferedSecs * 1_000_000L,
                C.TIME_UNSET,
                emptyList(),
                Array(selection.length()) { MediaChunkIterator.EMPTY },
            )
            return selection.selectedFormat.height
        }

        fun download(bytes: Int, seconds: Long) {
            val source = FileDataSource()
            val spec = DataSpec(Uri.parse("http://127.0.0.1/segment.m4s"))
            meter.onTransferStart(source, spec, true)
            ShadowSystemClock.advanceBy(Duration.ofSeconds(seconds))
            meter.onBytesTransferred(source, spec, true, bytes)
            meter.onTransferEnd(source, spec, true)
        }
    }

    private fun video(width: Int, height: Int, bitrate: Int) = Format.Builder()
        .setSampleMimeType(MimeTypes.VIDEO_H264)
        .setWidth(width)
        .setHeight(height)
        .setPeakBitrate(bitrate)
        .build()

    private object VideoRenderer : RendererCapabilities {
        override fun getName() = "video"
        override fun getTrackType() = C.TRACK_TYPE_VIDEO
        override fun supportsFormat(format: Format) = RendererCapabilities.create(
            C.FORMAT_HANDLED,
            RendererCapabilities.ADAPTIVE_SEAMLESS,
            RendererCapabilities.TUNNELING_NOT_SUPPORTED,
        )
        override fun supportsMixedMimeTypeAdaptation() = RendererCapabilities.ADAPTIVE_SEAMLESS
    }
}
