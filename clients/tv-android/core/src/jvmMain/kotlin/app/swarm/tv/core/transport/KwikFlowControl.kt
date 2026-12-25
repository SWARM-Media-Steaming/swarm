/**
 * Works around a connection flow-control credit leak in kwik (issue #556).
 *
 * kwik 0.10.3 (and still 0.12.x) advertises a connection-level receive window
 * and only slides it forward as the application *reads* stream bytes. When the
 * application closes a response body before reading it to the end —
 * `StreamInputStreamImpl.close()` -> `abortReading()` — kwik sends
 * STOP_SENDING and discards the buffered bytes **without returning their
 * credit to the connection window**. Worse, the bidirectional stream is
 * removed from the stream table at that moment (our request side already
 * finished), so the bytes the server had in flight, and the RESET_STREAM that
 * reveals the final size, are ignored too. Each seek that drops an HLS segment
 * therefore burns up to a full stream window (kwik's 250 KB) of its 2.5 MB
 * connection window for good (more with the larger stream window below);
 * after a few dozen of them the server cannot send a single byte on any stream
 * and every request stalls until the 30s read timeout.
 *
 * Fix, by reflection (kwik exposes none of this), following the
 * [configureKwikStreamReadTimeout] pattern — every step is non-fatal, an
 * unsupported kwik simply keeps its stock behavior:
 *
 *  1. [closeAndReclaim] snapshots `largestOffsetReceived`/`readOffset` under
 *     the stream's own receive lock, closes the stream, and credits the
 *     received-but-unread bytes to `StreamManager.updateConnectionFlowControl`.
 *  2. The close must not drop the stream from kwik's table, not even for a
 *     moment: kwik's receiver thread acknowledges and discards frames for an
 *     unknown stream, so a FIN or RESET_STREAM landing in that gap is never
 *     sent again and its credit is lost. kwik only drops a bidirectional
 *     stream once both sides are closed, so `outputClosed` is cleared first.
 *  3. If the peer's final size is not yet known, the stream stays in the table
 *     so a late FIN / RESET_STREAM still reaches it (kwik records `finalSize`
 *     on a closed stream without counting the data). A periodic sweep then
 *     credits `finalSize - largestOffsetAtAbort`, which is exactly what the
 *     peer spent of its connection window on the stream, and drops it.
 *
 * The connection window is also raised ([raiseKwikConnectionWindow]) so that
 * any residual leak cannot starve a viewing session.
 */
package app.swarm.tv.core.transport

import java.lang.reflect.Field
import java.lang.reflect.Method
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import tech.kwik.core.QuicStream

/**
 * Receive window for each response stream (issue #642). The server can have
 * at most this much unacknowledged-by-reading data in flight on one stream, so
 * a transfer tops out at this many bytes per round trip. kwik's default of
 * 250 KB capped an HLS segment near 17 Mbps at a 100 ms round trip; 2 MiB
 * keeps 40 Mbps up to about 400 ms. It is also the most kwik will buffer for
 * one response the player has stopped reading.
 */
internal const val STREAM_RECEIVE_WINDOW_BYTES: Long = 2L * 1024 * 1024

/**
 * Receive window requested for the whole connection. kwik's default is
 * 2.5 MB; this is only a flow-control *limit* (the per-stream windows still
 * bound what is buffered), so a larger value costs no memory up front.
 */
internal const val CONNECTION_RECEIVE_WINDOW_BYTES: Long = 64L * 1024 * 1024

/** How often pending aborted streams are checked for a known final size. */
internal const val FLOW_CONTROL_SWEEP_INTERVAL_MS: Long = 200L

/** Give up waiting for a final size after this long (the server answers STOP_SENDING in an RTT). */
internal const val FLOW_CONTROL_RECLAIM_GIVE_UP_MS: Long = 60_000L

/**
 * Sets the client connection receive window on kwik's builder. kwik 0.10.3's
 * `Builder` has no public setter, so write the builder's private
 * `connectionProperties`. Returns false (and leaves kwik's default) if the
 * internals are not as expected.
 */
internal fun raiseKwikConnectionWindow(builder: Any, bytes: Long = CONNECTION_RECEIVE_WINDOW_BYTES): Boolean {
    if (bytes <= 0) return false
    return runCatching {
        val propertiesField = findField(builder.javaClass, "connectionProperties")
        val properties = propertiesField.get(builder) ?: return false
        val setter = findMethod(properties.javaClass, "setMaxConnectionBufferSize", java.lang.Long.TYPE)
        val getter = findMethod(properties.javaClass, "maxConnectionBufferSize")
        // Never lower an existing larger value.
        if ((getter.invoke(properties) as Long) >= bytes) return true
        setter.invoke(properties, bytes)
        (getter.invoke(properties) as Long) == bytes
    }.getOrDefault(false)
}

private fun findField(type: Class<*>, name: String): Field {
    var current: Class<*>? = type
    while (current != null) {
        runCatching { current.getDeclaredField(name) }.getOrNull()?.let {
            it.isAccessible = true
            return it
        }
        current = current.superclass
    }
    throw NoSuchFieldException(name)
}

private fun findMethod(type: Class<*>, name: String, vararg params: Class<*>): Method {
    var current: Class<*>? = type
    while (current != null) {
        runCatching { current.getDeclaredMethod(name, *params) }.getOrNull()?.let {
            it.isAccessible = true
            return it
        }
        current = current.superclass
    }
    throw NoSuchMethodException(name)
}

/**
 * Per-connection helper that closes response streams without leaking
 * connection flow-control credit. One instance per [PeerQuicClient].
 */
internal class KwikFlowControlReclaimer {
    /** A closed stream whose final size the peer has not reported yet. */
    private class Pending(
        val stream: QuicStream,
        val input: Any,
        val streams: MutableMap<Any?, Any?>,
        val largestAtAbort: Long,
        val deadlineNanos: Long,
    )

    private val pending = ConcurrentLinkedQueue<Pending>()
    private val sweepScheduled = AtomicBoolean(false)

    /** Number of aborted streams still waiting for the peer's final size (diagnostics/tests). */
    internal val pendingCount: Int get() = pending.size

    /**
     * Closes [stream]'s input like `inputStream.close()` would, but returns
     * the unread bytes' credit to the connection window. Always closes the
     * stream even when reflection is unavailable.
     */
    fun closeAndReclaim(stream: QuicStream) {
        val input = stream.inputStream
        val reflected = runCatching { Reflected.resolve(stream) }.getOrNull()
        if (reflected == null) {
            input.close()
            return
        }
        var credit = 0L
        var largestAtAbort = -1L
        var finalSizeKnown = false
        val table = runCatching { reflected.streamTable(reflected.streamManager(stream)) }.getOrNull()
        if (table == null) {
            input.close()
            return
        }
        val closeFailure: Throwable? = try {
            // addMonitor guards addDataFrom/read; holding it freezes
            // largestOffsetReceived and readOffset across the abort.
            synchronized(reflected.addMonitor(input)) {
                val largest = reflected.largestOffsetReceived.getLong(input)
                val readOffset = reflected.readOffset(input)
                val finalSize = reflected.finalSize.getLong(input)
                // closed: an earlier abort already ran. reset: kwik's own
                // terminate() already credited the whole stream. aborted: the
                // connection is gone. Crediting again would double-count.
                val alreadyClosed = reflected.closed.getBoolean(input) ||
                    reflected.reset.getBoolean(input) ||
                    reflected.aborted.getBoolean(input)
                // Keeps the stream in the table across close(); see the header.
                reflected.outputClosed.setBoolean(stream, false)
                input.close()
                if (!alreadyClosed) {
                    largestAtAbort = largest
                    credit = (largest - readOffset).coerceAtLeast(0L)
                    if (finalSize >= 0) {
                        // Everything the peer will ever send is already accounted for.
                        credit = (finalSize - readOffset).coerceAtLeast(0L)
                        finalSizeKnown = true
                    }
                }
            }
            null
        } catch (error: Throwable) {
            error
        }
        if (closeFailure != null) {
            // Reflection broke mid-way: make sure the stream is still closed.
            runCatching { input.close() }
            table.remove(stream.streamId, stream)
            return
        }
        // A stream that was already closed (largestAtAbort < 0) is either
        // gone or still waiting on the sweep from its first close.
        if (finalSizeKnown) table.remove(stream.streamId, stream)
        runCatching {
            if (credit > 0) reflected.credit(stream, credit)
            if (largestAtAbort >= 0 && !finalSizeKnown) track(stream, reflected, table, largestAtAbort)
        }
    }

    private fun track(
        stream: QuicStream,
        reflected: Reflected,
        streams: MutableMap<Any?, Any?>,
        largestAtAbort: Long,
    ) {
        pending += Pending(
            stream = stream,
            input = stream.inputStream,
            streams = streams,
            largestAtAbort = largestAtAbort,
            deadlineNanos = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(FLOW_CONTROL_RECLAIM_GIVE_UP_MS),
        )
        scheduleSweep()
    }

    private fun scheduleSweep() {
        if (sweepScheduled.compareAndSet(false, true)) {
            sweeper.schedule({ sweep() }, FLOW_CONTROL_SWEEP_INTERVAL_MS, TimeUnit.MILLISECONDS)
        }
    }

    /** Credits streams whose final size is now known; forgets ones that timed out. Visible for tests. */
    internal fun sweep() {
        sweepScheduled.set(false)
        val now = System.nanoTime()
        val iterator = pending.iterator()
        while (iterator.hasNext()) {
            val entry = iterator.next()
            val reflected = runCatching { Reflected.resolve(entry.stream) }.getOrNull()
            val finalSize = reflected?.let { runCatching { it.finalSize.getLong(entry.input) }.getOrNull() } ?: -1L
            when {
                reflected != null && finalSize >= 0 -> {
                    iterator.remove()
                    entry.streams.remove(entry.stream.streamId, entry.stream)
                    val owed = finalSize - entry.largestAtAbort
                    if (owed > 0) runCatching { reflected.credit(entry.stream, owed) }
                }
                reflected == null || now - entry.deadlineNanos >= 0 -> {
                    iterator.remove()
                    entry.streams.remove(entry.stream.streamId, entry.stream)
                }
            }
        }
        if (pending.isNotEmpty()) scheduleSweep()
    }

    /** Reflection handles into kwik's stream classes, resolved once per class. */
    private class Reflected(
        val largestOffsetReceived: Field,
        val finalSize: Field,
        val closed: Field,
        val reset: Field,
        val aborted: Field,
        val outputClosed: Field,
        private val addMonitorField: Field,
        private val receiveBufferField: Field,
        private val readOffsetMethod: Method,
        private val streamManagerField: Field,
        private val streamsField: Field,
        private val updateConnectionFlowControl: Method,
    ) {
        fun addMonitor(input: Any): Any = addMonitorField.get(input)!!

        fun readOffset(input: Any): Long = readOffsetMethod.invoke(receiveBufferField.get(input)) as Long

        fun streamManager(stream: QuicStream): Any = streamManagerField.get(stream)!!

        @Suppress("UNCHECKED_CAST")
        fun streamTable(manager: Any): MutableMap<Any?, Any?> = streamsField.get(manager) as MutableMap<Any?, Any?>

        /** Returns [bytes] of connection window to the peer, in `Int`-sized steps. */
        fun credit(stream: QuicStream, bytes: Long) {
            val manager = streamManager(stream)
            var left = bytes
            while (left > 0) {
                val step = minOf(left, Int.MAX_VALUE.toLong()).toInt()
                updateConnectionFlowControl.invoke(manager, step)
                left -= step
            }
        }

        companion object {
            fun resolve(stream: QuicStream): Reflected {
                val streamClass = stream.javaClass
                val inputClass = stream.inputStream.javaClass
                val streamManagerField = findField(streamClass, "streamManager")
                val managerClass = Class.forName("tech.kwik.core.stream.StreamManager")
                val receiveBufferField = findField(inputClass, "receiveBuffer")
                val receiveBufferType = Class.forName("tech.kwik.core.stream.ReceiveBuffer")
                return Reflected(
                    largestOffsetReceived = findField(inputClass, "largestOffsetReceived"),
                    finalSize = findField(inputClass, "finalSize"),
                    closed = findField(inputClass, "closed"),
                    reset = findField(inputClass, "reset"),
                    aborted = findField(inputClass, "aborted"),
                    outputClosed = findField(streamClass, "outputClosed"),
                    addMonitorField = findField(inputClass, "addMonitor"),
                    receiveBufferField = receiveBufferField,
                    readOffsetMethod = findMethod(receiveBufferType, "readOffset"),
                    streamManagerField = streamManagerField,
                    streamsField = findField(managerClass, "streams"),
                    updateConnectionFlowControl = findMethod(managerClass, "updateConnectionFlowControl", Integer.TYPE),
                )
            }
        }
    }

    private companion object {
        /** One shared daemon thread runs every client's sweep. */
        val sweeper: ScheduledExecutorService = Executors.newSingleThreadScheduledExecutor { runnable ->
            Thread(runnable, "swarm-peer-flowcontrol").apply { isDaemon = true }
        }
    }
}
