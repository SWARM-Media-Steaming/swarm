/** Small transport rules shared by every player screen. */
package app.swarm.tv.app.ui.screens

/** "Previous" restarts the current song once playback is more than this
 * far in; before it, "Previous" steps to the actual previous track
 * (#161). */
const val MUSIC_PREVIOUS_RESTART_THRESHOLD_MS = 7_000L

enum class PreviousButtonAction { RESTART_CURRENT, PREVIOUS_TRACK }

/** Pure decision for what the Previous button does at [positionMs] — see
 * [MUSIC_PREVIOUS_RESTART_THRESHOLD_MS]. */
fun previousButtonAction(positionMs: Long): PreviousButtonAction =
    if (positionMs > MUSIC_PREVIOUS_RESTART_THRESHOLD_MS) {
        PreviousButtonAction.RESTART_CURRENT
    } else {
        PreviousButtonAction.PREVIOUS_TRACK
    }

/** "1:02:03" for an hour or more, "2:03" below it. Negative/unknown is 0:00. */
fun formatPlaybackClock(positionMs: Long): String {
    val totalSecs = positionMs.coerceAtLeast(0L) / 1000L
    val hours = totalSecs / 3600L
    val minutes = (totalSecs % 3600L) / 60L
    val seconds = totalSecs % 60L
    fun twoDigits(value: Long) = value.toString().padStart(2, '0')
    return if (hours > 0L) "$hours:${twoDigits(minutes)}:${twoDigits(seconds)}" else "$minutes:${twoDigits(seconds)}"
}

/** Where [positionMs] sits on a [durationMs]-long timeline, 0..1, or null when
 * the duration is unknown. */
fun scrubProgressFraction(positionMs: Long, durationMs: Long?): Float? {
    if (durationMs == null || durationMs <= 0L) return null
    return (positionMs.coerceIn(0L, durationMs).toDouble() / durationMs.toDouble()).toFloat()
}
