package app.swarm.tv.app.ui.screens

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.Util
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt

/** Keep Media3's usual buffering and end-of-stream handling, including when boost is off. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class AudioBoostSink(sink: AudioSink, private val boost: AudioBoostProcessor) : ForwardingAudioSink(sink) {
    private class Write(val data: ByteBuffer, val timeUs: Long)

    private var pending: Write? = null
    private var endTimeUs = 0L

    override fun configure(inputFormat: Format, specifiedBufferSize: Int, outputChannels: IntArray?) {
        super.configure(inputFormat, specifiedBufferSize, outputChannels)
        boost.configure(inputFormat)
    }

    override fun handleBuffer(buffer: ByteBuffer, presentationTimeUs: Long, encodedAccessUnitCount: Int): Boolean {
        // Media3 retries the same buffer after a partial write. Keep the same bytes
        // and position even if the viewer changes the level between attempts.
        val write = pending ?: run {
            val bytes = buffer.remaining()
            val data = boost.process(buffer)
            // The limiter holds audio back, so what comes out started that much earlier.
            val timeUs = presentationTimeUs - boost.delayUs
            endTimeUs = timeUs + boost.durationUs(bytes)
            Write(data, timeUs)
        }
        if (!send(write, encodedAccessUnitCount)) return false
        buffer.position(buffer.limit())
        return true
    }

    override fun playToEndOfStream() {
        // Play the last few milliseconds the limiter is still holding. Media3 calls
        // this again if the output cannot take them yet.
        val tail = pending ?: boost.drain()?.let { Write(it, endTimeUs) }
        if (tail == null || send(tail, 1)) super.playToEndOfStream()
    }

    private fun send(write: Write, encodedAccessUnitCount: Int): Boolean {
        val accepted = super.handleBuffer(write.data, write.timeUs, encodedAccessUnitCount)
        pending = write.takeUnless { accepted }
        return accepted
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

    // Interleaved samples: the first `held` are waiting to be played, then the new input.
    private var window = ShortArray(0)
    private var held = 0
    private var gains = DoubleArray(0)
    private var previousLevel = 0
    private var gain = 1.0
    private var holdFrames = 0

    /** How far the audio coming out of [process] is behind the audio going in. */
    val delayUs: Long
        get() = durationUs(held * Short.SIZE_BYTES)

    fun durationUs(bytes: Int): Long = pcmFormat?.let {
        bytes / (Short.SIZE_BYTES * it.channelCount) * C.MICROS_PER_SECOND / it.sampleRate
    } ?: 0L

    fun statusFor(outputEncoding: Int?): String = when {
        levelDb <= 0 -> "Off"
        outputEncoding == null -> "Unavailable: audio output not ready"
        !Util.isEncodingLinearPcm(outputEncoding) -> "Unavailable: passthrough audio cannot be boosted"
        pcmFormat == null -> "Unavailable on this audio output"
        else -> "Active on decoded audio"
    }

    fun configure(format: Format) {
        val previous = pcmFormat
        val next = format.takeIf {
            it.sampleMimeType == MimeTypes.AUDIO_RAW && it.pcmEncoding == C.ENCODING_PCM_16BIT
        }
        pcmFormat = next
        // Held audio stays valid when Media3 configures the same layout again.
        if (next?.sampleRate != previous?.sampleRate || next?.channelCount != previous?.channelCount) flush()
    }

    fun flush() {
        held = 0
        previousLevel = 0
        gain = 1.0
        holdFrames = 0
    }

    /** The audio still held back, or null if there is none. */
    fun drain(): ByteBuffer? {
        if (held == 0) return null
        // Pushing the same length of silence through brings out everything held.
        val tail = process(ByteBuffer.allocateDirect(held * Short.SIZE_BYTES).order(ByteOrder.nativeOrder()))
        held = 0
        return tail
    }

    /**
     * Returns as many samples as it is given. While boosting they run 5 ms behind,
     * which lets the level ease down ahead of a loud peak instead of jumping.
     */
    fun process(input: ByteBuffer): ByteBuffer {
        val format = pcmFormat ?: return input
        val level = levelDb.coerceIn(0, 10)
        // Off passes the audio through untouched. If some is already held back, keep
        // it moving at its original level until the next flush, so none is lost.
        if (level == 0 && held == 0) return input

        val channels = format.channelCount
        val lookahead = format.sampleRate / 200 // 5 ms
        val samples = input.asShortBuffer()
        val count = samples.limit()
        if (held == 0) {
            held = lookahead * channels
            window = ShortArray(held + count) // starts with 5 ms of silence
        } else if (window.size < held + count) {
            window = window.copyOf(held + count)
        }
        samples.get(window, held, count)

        val target = 10.0.pow(level / 20.0)
        // One gain for all channels, never more than their loudest sample allows:
        // clipping individual samples would change the waveform. Working backwards
        // starts each reduction early enough to arrive at the peak without a step.
        val frames = (held + count) / channels
        if (gains.size < frames) gains = DoubleArray(frames)
        val attack = (target - 1.0) / lookahead
        var limit = target
        for (frame in frames - 1 downTo 0) {
            var peak = 0
            for (channel in 0 until channels) {
                peak = maxOf(peak, abs(window[frame * channels + channel].toInt()))
            }
            val headroom = if (peak == 0) target else (Short.MAX_VALUE.toDouble() / peak).coerceIn(1.0, target)
            limit = minOf(headroom, limit + attack)
            gains[frame] = limit
        }

        // A new selection takes effect immediately.
        if (level != previousLevel) {
            previousLevel = level
            gain = target
            holdFrames = 0
        }
        // After a peak, hold for 50 ms so the level does not wobble between the waves
        // of a low note, then return to full boost over 200 ms.
        val release = (target - 1.0) * 5 / format.sampleRate

        // Decoder buffers can be read-only. Reuse a writable buffer for boosted PCM.
        if (output.capacity() < input.remaining()) {
            output = ByteBuffer.allocateDirect(input.remaining())
        }
        output.clear()
        output.order(input.order())
        for (frame in 0 until count / channels) {
            val allowed = gains[frame]
            if (allowed <= gain) {
                gain = allowed
                holdFrames = format.sampleRate / 20
            } else if (holdFrames > 0) {
                holdFrames--
            } else {
                gain = minOf(allowed, gain + release)
            }
            for (channel in 0 until channels) {
                output.putShort((window[frame * channels + channel] * gain).roundToInt().toShort())
            }
        }
        window.copyInto(window, 0, count, count + held)
        output.flip()
        return output
    }
}
