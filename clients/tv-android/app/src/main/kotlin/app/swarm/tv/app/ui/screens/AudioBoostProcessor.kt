package app.swarm.tv.app.ui.screens

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.Util
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import java.nio.ByteBuffer
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt

/** Keep Media3's usual buffering and end-of-stream handling, including when boost is off. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class AudioBoostSink(sink: AudioSink, private val boost: AudioBoostProcessor) : ForwardingAudioSink(sink) {
    private var pending: ByteBuffer? = null

    override fun configure(inputFormat: Format, specifiedBufferSize: Int, outputChannels: IntArray?) {
        super.configure(inputFormat, specifiedBufferSize, outputChannels)
        boost.configure(inputFormat)
    }

    override fun handleBuffer(buffer: ByteBuffer, presentationTimeUs: Long, encodedAccessUnitCount: Int): Boolean {
        // Media3 retries the same buffer after a partial write. Keep the same bytes
        // and position even if the viewer changes the level between attempts.
        val output = pending ?: boost.process(buffer)
        if (!super.handleBuffer(output, presentationTimeUs, encodedAccessUnitCount)) {
            pending = output
            return false
        }
        pending = null
        buffer.position(buffer.limit())
        return true
    }

    override fun flush() {
        pending = null
        boost.flush()
        super.flush()
    }

    override fun reset() {
        pending = null
        boost.flush()
        super.reset()
    }
}

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class AudioBoostProcessor(initialLevelDb: Int) {
    // The pause menu writes on the main thread. Read once per buffer on the playback thread.
    @Volatile
    var levelDb = initialLevelDb

    @Volatile
    private var pcmFormat: Format? = null
    private var output = ByteBuffer.allocateDirect(0)
    private var previousLevel = 0
    private var previousGain = 1.0

    fun statusFor(outputEncoding: Int?): String = when {
        levelDb <= 0 -> "Off"
        outputEncoding == null -> "Unavailable: audio output not ready"
        !Util.isEncodingLinearPcm(outputEncoding) -> "Unavailable: passthrough audio cannot be boosted"
        pcmFormat == null -> "Unavailable on this audio output"
        else -> "Active on decoded audio"
    }

    fun configure(format: Format) {
        pcmFormat = format.takeIf {
            it.sampleMimeType == MimeTypes.AUDIO_RAW && it.pcmEncoding == C.ENCODING_PCM_16BIT
        }
        flush()
    }

    fun flush() {
        previousLevel = 0
        previousGain = 1.0
    }

    fun process(input: ByteBuffer): ByteBuffer {
        val format = pcmFormat ?: return input
        val level = levelDb.coerceIn(0, 10)
        if (level == 0) {
            previousLevel = 0
            return input
        }

        val samples = input.asShortBuffer()
        val target = 10.0.pow(level / 20.0)
        // Limit the gain of the entire buffer, including every channel, before
        // multiplying. Clipping individual samples would change the waveform.
        var peak = 0
        for (index in 0 until samples.limit()) {
            peak = maxOf(peak, abs(samples[index].toInt()))
        }
        val headroom = if (peak == 0) target else maxOf(1.0, Short.MAX_VALUE.toDouble() / peak)
        // Recover gradually after a loud peak to avoid jumping back to full gain
        // at the next decoder buffer. A new selection takes effect immediately.
        val seconds = samples.limit().toDouble() / format.channelCount / format.sampleRate
        val gain = if (level == previousLevel) {
            minOf(target, headroom, previousGain + (target - 1.0) * seconds)
        } else {
            minOf(target, headroom)
        }
        previousGain = gain
        previousLevel = level

        // Decoder buffers can be read-only. Reuse a writable buffer for boosted PCM.
        if (output.capacity() < input.remaining()) {
            output = ByteBuffer.allocateDirect(input.remaining())
        }
        output.clear()
        output.order(input.order())
        for (index in 0 until samples.limit()) {
            output.putShort((samples[index] * gain).roundToInt().toShort())
        }
        output.flip()
        return output
    }
}
