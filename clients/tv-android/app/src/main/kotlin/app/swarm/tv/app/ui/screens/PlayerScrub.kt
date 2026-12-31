/**
 * Netflix-style rewind/fast-forward scrubbing for [PlayerScreen] (#498).
 *
 * Every rewind/fast-forward press — D-pad left/right on the bare playing
 * surface, or the remote's dedicated transport keys — moves the target by
 * [PLAYBACK_SEEK_STEP_MS] (15 seconds). Holding the button keeps stepping in
 * those same 15-second increments, throttled by [SCRUB_REPEAT_INTERVAL_MS] so
 * Android's fast key-repeat cannot fly through a whole movie in a few
 * seconds. While the target moves, [SeekScrubOverlay] shows a timeline bar of
 * where the target sits in the movie/episode and a small picture of the scene
 * at that target ([ScenePictures]). The real Player.seekTo commits only once
 * presses go quiet (#443) and the player is done with the seek before it.
 */
package app.swarm.tv.app.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmBorder
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmSurface
import app.swarm.tv.app.ui.theme.SwarmText
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeoutOrNull

/** Minimum gap between two applied steps while a rewind/fast-forward button
 * is held. Android redelivers ACTION_DOWN every ~50 ms during a hold; at one
 * 15-second step per redelivery a 2-hour movie would pass in ~24 seconds and
 * the preview could never keep up. 150 ms paces a hold at ~100 seconds of
 * media per real second. The first press of a gesture is never throttled. */
internal const val SCRUB_REPEAT_INTERVAL_MS = 150L

/** How long the timeline bar stays up after a scrub commits, so the viewer
 * can see where the jump landed before it fades away. */
internal const val SCRUB_BAR_LINGER_MS = 1_500L

/** The displayed target and the pending seek can end independently. A fresh target
 * also tracks presses clamped to the same position at either end of a title. */
internal class ScrubSeekState {
    class Target(val positionMs: Long)

    var pendingTarget by mutableStateOf<Target?>(null)
        private set
    var displayedTarget by mutableStateOf<Target?>(null)
        private set

    fun queue(positionMs: Long) {
        val target = Target(positionMs)
        pendingTarget = target
        displayedTarget = target
    }

    /** Null when a newer press has replaced [target]. [playerReady] returns
     * once the player can take the next seek; while it waits, presses keep
     * moving the target. */
    suspend fun takeTargetAfterQuiet(target: Target, playerReady: suspend () -> Unit = {}): Long? {
        delay(SEEK_COALESCE_QUIET_MS)
        playerReady()
        if (pendingTarget !== target) return null
        pendingTarget = null
        return target.positionMs
    }

    suspend fun dismissAfterTimeout(target: Target) {
        delay(SEEK_COALESCE_QUIET_MS + SCRUB_BAR_LINGER_MS)
        if (displayedTarget === target) dismiss()
    }

    fun dismiss() {
        displayedTarget = null
    }
}

/** Longest wait for the player before a seek goes ahead anyway. */
internal const val SEEK_READY_TIMEOUT_MS = 3_000L

/** How long the player gets to play after a seek before the next one. */
internal const val SEEK_REST_MS = 400L

/** One seek at a time. A seek empties the TV's video decoder and restarts its
 * sound output; asking again while it is still doing that is what made a Fire
 * TV's decoder hang for good (see FrozenPlayback.kt). */
internal class SeekPacing(private val isBuffering: () -> Boolean, private val now: () -> Long) {
    private var readyAtMs: Long? = null

    fun onReady() {
        readyAtMs = now()
    }

    suspend fun awaitReady() {
        withTimeoutOrNull(SEEK_READY_TIMEOUT_MS) {
            while (isBuffering()) delay(50L)
            readyAtMs?.let { delay(it + SEEK_REST_MS - now()) }
        }
    }
}

/** True when a rewind/fast-forward key event should move the scrub target.
 * A fresh press ([repeatCount] 0) always applies; a key-repeat while held
 * applies only once [SCRUB_REPEAT_INTERVAL_MS] has passed since the last
 * applied step. */
internal fun shouldApplySeekStep(
    repeatCount: Int,
    eventTimeMs: Long,
    lastAppliedEventTimeMs: Long?,
): Boolean =
    repeatCount == 0 ||
        lastAppliedEventTimeMs == null ||
        eventTimeMs - lastAppliedEventTimeMs >= SCRUB_REPEAT_INTERVAL_MS

private val SCENE_PICTURE_WIDTH = 240.dp

/** The framed picture of where a skip is heading. */
@Composable
internal fun ScenePicture(picture: ImageBitmap, clock: String, width: Dp, modifier: Modifier = Modifier) {
    Image(
        bitmap = picture,
        contentDescription = "Preview at $clock",
        contentScale = ContentScale.Crop,
        modifier = modifier
            .width(width)
            .height(width * 9f / 16f)
            .clip(RoundedCornerShape(6.dp))
            .border(BorderStroke(2.dp, SwarmAccent), RoundedCornerShape(6.dp))
            .background(SwarmSurface)
            .testTag(UatTestTags.PLAYER_SCRUB_PREVIEW),
    )
}

/**
 * Bottom-of-screen scrub feedback: a timeline bar showing where
 * [positionMs] sits within [durationMs], the elapsed and remaining time, and
 * a small preview card riding above the playhead. [preview] is the picture of
 * the scene there, when there is one; without it the card collapses to just
 * the time bubble.
 */
@Composable
internal fun SeekScrubOverlay(
    positionMs: Long,
    durationMs: Long?,
    preview: ImageBitmap?,
    modifier: Modifier = Modifier,
) {
    val fraction = scrubProgressFraction(positionMs, durationMs)
    val clock = formatPlaybackClock(positionMs)
    Box(
        modifier = modifier
            .fillMaxWidth()
            .testTag(UatTestTags.PLAYER_SCRUB_OVERLAY)
            .background(
                Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = 0.78f))),
            )
            .padding(start = 42.dp, end = 42.dp, top = 48.dp, bottom = 30.dp),
    ) {
        BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
            val cardWidth = if (preview != null) SCENE_PICTURE_WIDTH else 96.dp
            val trackWidth = maxWidth
            val cardStart = ((trackWidth * (fraction ?: 0f)) - cardWidth / 2)
                .coerceIn(0.dp, (trackWidth - cardWidth).coerceAtLeast(0.dp))
            Column(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier
                        .offset(x = cardStart)
                        .width(cardWidth),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    if (preview != null) {
                        ScenePicture(preview, clock, SCENE_PICTURE_WIDTH)
                        Spacer(modifier = Modifier.height(6.dp))
                    }
                    Text(
                        clock,
                        color = SwarmText,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Bold,
                        modifier = Modifier
                            .background(Color.Black.copy(alpha = 0.65f), RoundedCornerShape(4.dp))
                            .padding(horizontal = 10.dp, vertical = 3.dp)
                            .testTag(UatTestTags.PLAYER_SCRUB_TIME),
                    )
                }
                Spacer(modifier = Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(14.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(5.dp)
                            .clip(RoundedCornerShape(3.dp))
                            .background(SwarmBorder),
                    ) {
                        Box(
                            modifier = Modifier
                                .fillMaxHeight()
                                .fillMaxWidth(fraction ?: 0f)
                                .background(SwarmAccent),
                        )
                    }
                    if (fraction != null) {
                        Box(
                            modifier = Modifier
                                .offset(x = (trackWidth * fraction - 7.dp).coerceIn(0.dp, trackWidth - 14.dp))
                                .size(14.dp)
                                .clip(CircleShape)
                                .background(SwarmAccent),
                        )
                    }
                }
                Spacer(modifier = Modifier.height(6.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(clock, color = SwarmMuted, fontSize = 12.sp)
                    if (durationMs != null && durationMs > 0L) {
                        Text(
                            "-" + formatPlaybackClock(durationMs - positionMs.coerceIn(0L, durationMs)),
                            color = SwarmMuted,
                            fontSize = 12.sp,
                        )
                    }
                }
            }
        }
    }
}
