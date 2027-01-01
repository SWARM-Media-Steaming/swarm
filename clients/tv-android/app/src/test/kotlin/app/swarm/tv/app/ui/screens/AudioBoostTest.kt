package app.swarm.tv.app.ui.screens

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.exoplayer.audio.AudioSink
import java.lang.reflect.Proxy
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
class AudioBoostTest {
    private val stereoFormat = Format.Builder()
        .setSampleMimeType(MimeTypes.AUDIO_RAW)
        .setSampleRate(48_000)
        .setChannelCount(2)
        .setPcmEncoding(C.ENCODING_PCM_16BIT)
        .build()
    private val processor = AudioBoostProcessor(0).apply { configure(stereoFormat) }

    private fun buffer(samples: ShortArray): ByteBuffer =
        ByteBuffer.allocateDirect(samples.size * 2).order(ByteOrder.nativeOrder()).apply {
            asShortBuffer().put(samples)
        }

    private fun ByteBuffer.samples(): ShortArray =
        asShortBuffer().let { view -> ShortArray(view.remaining()).also { view.get(it) } }

    /** Plays a whole clip, including whatever the processor was still holding at its end. */
    private fun play(vararg samples: Short): ShortArray {
        val output = processor.process(buffer(samples)).samples()
        val tail = processor.drain()?.samples() ?: ShortArray(0)
        return (output + tail).takeLast(samples.size).toShortArray()
    }

    @Test
    fun `changing boost scales both channels by the selected decibels and off restores the original`() {
        val stereo = shortArrayOf(1000, -2000, -1000, 2000, 0, 0)
        for ((level, expected) in listOf(
            0 to shortArrayOf(1000, -2000, -1000, 2000, 0, 0),
            3 to shortArrayOf(1413, -2825, -1413, 2825, 0, 0),
            6 to shortArrayOf(1995, -3991, -1995, 3991, 0, 0),
            10 to shortArrayOf(3162, -6325, -3162, 6325, 0, 0),
            0 to stereo,
        )) {
            processor.levelDb = level
            assertArrayEquals(expected, play(*stereo), "Level $level dB")
        }
    }

    @Test
    fun `a loud peak limits both channels together without clipping or wrapping`() {
        processor.levelDb = 10
        assertArrayEquals(
            shortArrayOf(-32767, 8192, 16384, -8192),
            play(-20000, 5000, 10000, -5000),
        )
        assertArrayEquals(
            shortArrayOf(Short.MIN_VALUE, 1000),
            play(Short.MIN_VALUE, 1000),
        )
        processor.flush()
        assertArrayEquals(shortArrayOf(3162, -3162), play(1000, -1000))

        // A peak late in a later buffer: the steady left channel eases down to it
        // without a jump at any buffer edge, then returns to full boost.
        processor.flush()
        val left = (0 until 20).flatMap { block ->
            val pcm = ShortArray(960 * 2) { if (it % 2 == 0) 8000 else 0 }
            if (block == 1) pcm[900 * 2 + 1] = Short.MAX_VALUE
            processor.process(buffer(pcm)).samples().filterIndexed { index, _ -> index % 2 == 0 }
        }.drop(240).map { it.toInt() }
        assertEquals(listOf(25298, 8000, 25298), listOf(left[959], left[960 + 900], left.last()))
        val largestStep = left.zipWithNext { a, b -> abs(b - a) }.max()
        assertTrue(largestStep <= 73) { "The level jumped by $largestStep between two samples" }
    }

    @Test
    fun `all audio reaches a busy output on time, including what is held at the end`() {
        val written = mutableListOf<Short>()
        val times = mutableListOf<Long>()
        var busy = false
        var ended = false
        val output = Proxy.newProxyInstance(
            AudioSink::class.java.classLoader,
            arrayOf(AudioSink::class.java),
        ) { _, method, args ->
            when (method.name) {
                // Refuse every other write, as a full AudioTrack does.
                "handleBuffer" -> {
                    busy = !busy
                    if (!busy) {
                        val data = args[0] as ByteBuffer
                        written += data.samples().toList()
                        times += args[1] as Long
                        data.position(data.limit())
                    }
                    !busy
                }
                "playToEndOfStream" -> ended = true
                else -> Unit
            }
        } as AudioSink
        processor.levelDb = 6
        val sink = AudioBoostSink(output, processor)
        sink.configure(stereoFormat, 0, null)

        val clip = buffer(ShortArray(480 * 2) { if (it % 2 == 0) 1000 else -1000 })
        while (!sink.handleBuffer(clip, 1_000_000, 1)) Unit
        while (!ended) sink.playToEndOfStream()

        assertArrayEquals(
            ShortArray(480 * 2) { if (it % 2 == 0) 1995 else -1995 },
            written.drop(240 * 2).toShortArray(),
        )
        assertEquals(listOf(995_000L, 1_005_000L), times)
    }

    @Test
    fun `availability follows the input and output and unsupported audio passes through`() {
        assertEquals("Off", processor.statusFor(null))
        processor.levelDb = 6
        assertEquals("Unavailable: audio output not ready", processor.statusFor(null))
        assertEquals("Active on decoded audio", processor.statusFor(C.ENCODING_PCM_16BIT))

        val passthrough = Format.Builder().setSampleMimeType(MimeTypes.AUDIO_AC3).build()
        val highResolution = stereoFormat.buildUpon().setPcmEncoding(C.ENCODING_PCM_24BIT).build()
        for ((format, encoding) in listOf(
            passthrough to C.ENCODING_AC3,
            highResolution to C.ENCODING_PCM_16BIT,
        )) {
            processor.configure(format)
            assertTrue(processor.statusFor(encoding).startsWith("Unavailable"))
            assertArrayEquals(shortArrayOf(1000, -1000), play(1000, -1000))
        }
    }
}
