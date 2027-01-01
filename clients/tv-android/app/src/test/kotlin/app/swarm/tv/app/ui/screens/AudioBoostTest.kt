package app.swarm.tv.app.ui.screens

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import java.nio.ByteBuffer
import java.nio.ByteOrder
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

    private fun play(vararg samples: Short): ShortArray {
        val input = ByteBuffer.allocateDirect(samples.size * 2).order(ByteOrder.nativeOrder())
        samples.forEach { input.putShort(it) }
        input.flip()
        val output = processor.process(input).asShortBuffer()
        return ShortArray(output.remaining()).also { output.get(it) }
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
