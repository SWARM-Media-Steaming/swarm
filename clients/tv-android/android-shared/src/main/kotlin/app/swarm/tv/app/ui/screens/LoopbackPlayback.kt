/**
 * How SWARM's Android players read from the loopback proxy: what counts as
 * the server being away, how long to keep trying, and how much to buffer.
 * Shared by the Fire TV app and the phone and tablet app (clients/mobile).
 */
@file:androidx.annotation.OptIn(UnstableApi::class)

package app.swarm.tv.app.ui.screens

import android.content.Context
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.trackselection.AdaptiveTrackSelection
import androidx.media3.exoplayer.trackselection.DefaultTrackSelector
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy.LoadErrorInfo
import java.io.EOFException
import java.io.IOException
import java.net.ProtocolException
import java.net.SocketException
import java.net.SocketTimeoutException

private const val SERVER_OFFLINE_RETRY_DELAY_MS = 2_000L

/** Media3 normally gives up after a small number of failed loads. A server
 * outage is different from a bad asset or decoder failure: keep requesting
 * the current Range/HLS segment so already-buffered media can play out and
 * playback can resume without user intervention when the route returns. */
private class ServerOfflineRetryPolicy : DefaultLoadErrorHandlingPolicy(Int.MAX_VALUE) {
    override fun getRetryDelayMsFor(loadErrorInfo: LoadErrorInfo): Long {
        val responseCode = playbackHttpResponseCode(loadErrorInfo.exception)
        return when {
            isServerOfflineLoadError(loadErrorInfo.exception) -> SERVER_OFFLINE_RETRY_DELAY_MS
            // A permanent HTTP response (especially the expired-session
            // 404 handled by onPlayerError) must not inherit the unlimited
            // transport retry count.
            responseCode != null -> C.TIME_UNSET
            else -> super.getRetryDelayMsFor(loadErrorInfo)
        }
    }
}

internal fun serverOfflineMediaSourceFactory(context: Context): DefaultMediaSourceFactory =
    DefaultMediaSourceFactory(context.applicationContext)
        .setLoadErrorHandlingPolicy(ServerOfflineRetryPolicy())

internal fun isServerOfflineHttpStatus(responseCode: Int): Boolean =
    responseCode == 500 || responseCode == 502 || responseCode == 503 || responseCode == 504

internal fun playbackHttpResponseCode(error: Throwable): Int? =
    generateSequence<Throwable>(error) { it.cause }
        .filterIsInstance<HttpDataSource.InvalidResponseCodeException>()
        .firstOrNull()
        ?.responseCode

/** Intentionally narrow: codec/parser failures and permanent 4xx asset
 * errors must still become terminal player errors instead of retry loops. */
internal fun isServerOfflineLoadError(error: IOException): Boolean =
    generateSequence<Throwable>(error) { it.cause }.any { cause ->
        when (cause) {
            is HttpDataSource.InvalidResponseCodeException -> isServerOfflineHttpStatus(cause.responseCode)
            is SocketException,
            is SocketTimeoutException,
            is EOFException,
            is ProtocolException,
            -> true
            else -> false
        }
    }

/** Only a missing negotiated stream is self-healable. A 404 reported under
 * another Media3 category, or a different bad HTTP status, needs the normal
 * error path instead of an automatic replay loop. */
internal fun shouldRecoverExpiredPlaybackSession(errorCode: Int, responseCode: Int?): Boolean =
    errorCode == PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS && responseCode == 404

/** Delays an offline report until a retryable load failure actually exhausts
 * the player's buffer. A single timed-out prefetch can recover without the
 * viewer noticing (and without the server ever going offline), so reporting
 * from AnalyticsListener.onLoadError alone produces false alarms. */
internal class PlaybackOutageTracker {
    private var pendingContext: String? = null
    private var reported = false

    val isPending: Boolean
        get() = pendingContext != null

    fun onLoadError(context: String, playbackState: Int): String? {
        if (pendingContext == null) pendingContext = context
        return reportIfBuffering(playbackState)
    }

    fun onPlaybackStateChanged(playbackState: Int): String? = reportIfBuffering(playbackState)

    fun onLoadCompleted() {
        pendingContext = null
        reported = false
    }

    private fun reportIfBuffering(playbackState: Int): String? {
        val context = pendingContext ?: return null
        if (reported || playbackState != Player.STATE_BUFFERING) return null
        reported = true
        return context
    }
}

internal fun playbackErrorContext(error: PlaybackException, player: Player): String {
    val causes = generateSequence<Throwable>(error) { it.cause }
        .take(6)
        .joinToString(" -> ") { cause ->
            val detail = cause.message?.takeIf { it.isNotBlank() }
            if (detail == null) cause.javaClass.simpleName else "${cause.javaClass.simpleName}: $detail"
        }
    return buildString {
        append("error_code=").append(error.errorCode)
        append("; error_code_name=").append(error.errorCodeName)
        append("; position_ms=").append(player.currentPosition)
        append("; buffered_position_ms=").append(player.bufferedPosition)
        append("; duration_ms=").append(player.duration)
        append("; playback_state=").append(player.playbackState)
        append("; play_when_ready=").append(player.playWhenReady)
        append("; causes=").append(causes)
    }
}

// Media3's own defaults (DEFAULT_BUFFER_FOR_PLAYBACK_MS = 2_500,
// DEFAULT_BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MS = 5_000) size these for a
// real internet path. Our source is a same-device loopback proxy, so the two
// cases are sized differently:
// - Startup and seeks use a tiny buffer so the picture appears quickly.
// - A rebuffer means the network path behind the proxy is not keeping up.
//   Resuming on a sliver of video would stall again at once, so wait for more
//   and trade rapid stop-start playback for fewer, longer pauses (#641).
private const val LOOPBACK_BUFFER_FOR_PLAYBACK_MS = 500
private const val LOOPBACK_BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MS = 5_000

/** The video player's buffering policy. Min/max stay at Media3's defaults
 * since those bound steady-state memory use. */
internal fun loopbackLoadControl(): DefaultLoadControl = DefaultLoadControl.Builder()
    .setBufferDurationsMs(
        DefaultLoadControl.DEFAULT_MIN_BUFFER_MS,
        DefaultLoadControl.DEFAULT_MAX_BUFFER_MS,
        LOOPBACK_BUFFER_FOR_PLAYBACK_MS,
        LOOPBACK_BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MS,
    )
    .build()

// Media3's own default (AdaptiveTrackSelection.DEFAULT_MIN_DURATION_FOR_QUALITY_INCREASE_MS
// = 10_000) let quality bounce back up after only ten seconds of recovered
// bandwidth, rapidly reselecting renditions whenever the estimate hovered
// near a rendition boundary (#67). Widening the hold to 30s only gates
// *increases* — a further downgrade is never delayed, since that path
// reacts to the current bandwidth estimate rather than this cooldown.
private const val QUALITY_INCREASE_HOLD_MS = 30_000

/** Widens the quality-increase hold from Media3's 10s default to 30s
 * (see QUALITY_INCREASE_HOLD_MS) so a downgraded rendition sticks for at
 * least that long before ExoPlayer switches back up. Further downgrades on
 * continued/worsening bandwidth are unaffected. */
internal fun playbackTrackSelector(context: Context): DefaultTrackSelector = DefaultTrackSelector(
    context,
    AdaptiveTrackSelection.Factory(
        QUALITY_INCREASE_HOLD_MS,
        AdaptiveTrackSelection.DEFAULT_MAX_DURATION_FOR_QUALITY_DECREASE_MS,
        AdaptiveTrackSelection.DEFAULT_MIN_DURATION_TO_RETAIN_AFTER_DISCARD_MS,
        AdaptiveTrackSelection.DEFAULT_BANDWIDTH_FRACTION,
    ),
)
