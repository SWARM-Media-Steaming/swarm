/** Getting a server to play something, and telling it when that is over. */
package app.swarm.mobile.playback

import app.swarm.mobile.connect.Servers
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.library.Library
import app.swarm.mobile.platform.PlaybackSource
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.report.ProblemReporter
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.connect.connectionFailureMessage
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.launch

/** A stream one server set aside for this device. It must be released with [Negotiator.release]. */
data class Session(
    val entry: MergedEntry,
    val server: SwarmDevice,
    val source: PlaybackSource,
    /** Where in the title the stream begins. HLS starts at the resume point; a direct file at zero. */
    val offsetMs: Long,
    /** Where the player should start within the stream. */
    val startMs: Long,
) {
    val id: String get() = source.sessionId
    val hls: Boolean get() = source.mode == PlaybackMode.HLS
}

class PlaybackUnavailable(message: String, cause: Throwable? = null) : Exception(message, cause)

class Negotiator(
    private val platform: Platform,
    private val saved: SavedState,
    private val library: Library,
    private val servers: Servers,
    private val reporter: ProblemReporter,
    private val scope: CoroutineScope,
) {
    /**
     * Asks each server that has [entry], best first. Servers are independent,
     * so one that is off or busy is no reason not to use another. The reason
     * given for failing is the preferred server's.
     */
    suspend fun open(entry: MergedEntry, startMs: Long): Session {
        val capabilities = capabilitiesFor(
            platform.device.capabilities,
            mobileData = platform.network.state.value.mobileData,
            originalOnMobileData = saved.data.value.originalOnMobileData,
        )
        var failure: PlaybackUnavailable? = null
        for (server in library.sourcesOf(entry)) {
            try {
                val source = prepare(server, entry.copyOn(server.deviceId).entryKey, startMs / 1_000, capabilities)
                val hls = source.mode == PlaybackMode.HLS
                // The server starts HLS on a whole second, so that is where the stream's zero is.
                val offsetMs = if (hls) startMs / 1_000 * 1_000 else 0
                return Session(entry, server, source, offsetMs, startMs = if (hls) 0 else startMs)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                platform.log("${server.name} could not play a title", error)
                if (failure == null) failure = PlaybackUnavailable(explain(server, error), error)
            }
        }
        throw failure ?: PlaybackUnavailable("No server this device uses has that any more.")
    }

    /**
     * Abandoning this closes the request, which makes the server drop it. If
     * the answer came in first there is a session nobody will use: release it.
     */
    private suspend fun prepare(
        server: SwarmDevice,
        entryKey: String,
        startSecs: Long,
        capabilities: CapabilityProfile,
    ): PlaybackSource {
        val answer = scope.async { runCatching { platform.servers.preparePlayback(server, entryKey, startSecs, capabilities) } }
        try {
            return answer.await().getOrThrow()
        } catch (cancelled: CancellationException) {
            answer.cancel()
            scope.launch {
                answer.join()
                if (!answer.isCancelled) {
                    answer.await().onSuccess { platform.servers.stopPlayback(server, it.sessionId) }
                }
            }
            throw cancelled
        }
    }

    private fun explain(server: SwarmDevice, error: Exception): String =
        if (platform.servers.lastAttempt(server.deviceId) != null || !platform.network.state.value.online) {
            whyLost(server)
        } else {
            error.message ?: "Could not prepare playback."
        }

    /** The sentence for a server that stopped answering during playback. */
    fun whyLost(server: SwarmDevice): String {
        servers.noteLost(server)
        return connectionFailureMessage(servers.explain(server), server.name)
    }

    /** Frees what the server set aside. Runs to the end whatever the caller does next. */
    fun release(session: Session): Job = scope.launch {
        try {
            platform.servers.stopPlayback(session.server, session.id)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            platform.log("could not release a playback session", error)
        }
    }

    fun reportFailure(entry: MergedEntry, server: SwarmDevice?, message: String, detail: String? = null) {
        (server ?: library.sourcesOf(entry).firstOrNull())?.let { reporter.automatic(it, message, entry, detail) }
    }
}
