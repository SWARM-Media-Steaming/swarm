package app.swarm.tv.app.ui.screens

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.params.ParameterizedTest
import org.junit.jupiter.params.provider.ValueSource

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
class AudioBoostContinuityTest {
    @ParameterizedTest(name = "+{0} dB")
    @ValueSource(ints = [6, 10])
    fun `a later peak does not introduce a sharp edge into a steady tone`(levelDb: Int) {
        val processor = AudioBoostProcessor(levelDb)
        processor.configure(
            Format.Builder()
                .setSampleMimeType(MimeTypes.AUDIO_RAW)
                .setPcmEncoding(C.ENCODING_PCM_16BIT)
                .setSampleRate(48_000)
                .setChannelCount(2)
                .build(),
        )

        // Two 20 ms blocks of continuous 1 kHz audio. Only the right channel
        // has a transient, 18.75 ms into the second block.
        fun playBlock(peakFrame: Int): IntArray {
            val pcm = ByteBuffer.allocateDirect(960 * 4).order(ByteOrder.nativeOrder())
            repeat(960) { frame ->
                pcm.putShort((8000 * cos(2 * PI * frame / 48)).roundToInt().toShort())
                pcm.putShort(if (frame == peakFrame) Short.MAX_VALUE else 0)
            }
            pcm.flip()
            val output = processor.process(pcm).asShortBuffer()
            return IntArray(960) { frame -> output[frame * 2].toInt() }
        }

        val before = playBlock(-1)
        val after = playBlock(900)
        val step = abs(after.first() - before.last())
        // Even a full-scale sine at this frequency cannot move farther in
        // one sample. Allow rounding and any gain reduction within that bound.
        val fullScaleStep = 2 * 32768 * sin(PI / 48) + 1
        assertTrue(step <= fullScaleStep) {
            "At +$levelDb dB the unchanged tone jumped from ${before.last()} to ${after.first()} " +
                "before the peak (step $step, full-scale sine limit $fullScaleStep)"
        }
    }
}
