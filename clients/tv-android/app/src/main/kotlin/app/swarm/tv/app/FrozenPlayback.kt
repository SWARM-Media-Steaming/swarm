/**
 * Getting out of a player that froze.
 *
 * Skipping around a lot can leave a Fire TV's own video decoder hanging inside
 * the call that empties it. Nothing in the app can interrupt that call. The
 * player's thread waits forever, and `release()` gives up after half a second
 * and leaves everything it held behind. On TVs with a single output for Dolby
 * sound, every later movie then fails until the app's process ends.
 *
 * So [FrozenPlayers] notices such a player, and [RestartActivity] ends the
 * process and opens SWARM again where the viewer was ([ResumeAfterRestart]).
 */
package app.swarm.tv.app

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.SystemClock
import android.util.Log
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import java.io.File
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withTimeoutOrNull

private const val LOG_TAG = "SwarmFrozenPlayback"
private const val CHECK_INTERVAL_MS = 2_000L
private const val QUICK_ANSWER_MS = 300L

/** Opening or emptying a slow decoder can keep a healthy player busy for a few
 * seconds. Checks are counted, not timed, so time in which Android paused the
 * whole app does not count against the player. */
private const val MISSED_CHECKS_WHEN_FROZEN = 4

/** Watches the thread of every player SWARM builds, including released ones, until it ends. Main thread only. */
internal object FrozenPlayers {
    private class Watched(val thread: Thread, val handler: Handler) {
        @Volatile
        var answered = true
        var missed = 0
        val stillBusy get() = !answered && thread.isAlive
    }

    private val main = Handler(Looper.getMainLooper())
    private val watched = mutableListOf<Watched>()
    private val checkPlayers = Runnable(::check)
    private val _frozen = MutableStateFlow(false)

    /** Whether any player is frozen. Then only a new process helps. */
    val frozen: StateFlow<Boolean> = _frozen.asStateFlow()

    /** Where the frozen player hangs, for the report to the server. */
    var frozenAt: String = ""
        private set

    @OptIn(UnstableApi::class)
    fun watch(player: ExoPlayer) = watch(player.playbackLooper)

    fun watch(looper: Looper) {
        scheduleCheck()
        watched += Watched(looper.thread, Handler(looper))
    }

    /** After a playback error: whether it turns out that a player froze, which explains the error. */
    suspend fun explainsError(): Boolean {
        // Ask right away, so a healthy TV shows the error without a wait.
        watched.filter { it.answered }.forEach(::ask)
        delay(QUICK_ANSWER_MS)
        if (watched.none { it.stillBusy }) return false
        return withTimeoutOrNull(CHECK_INTERVAL_MS * (MISSED_CHECKS_WHEN_FROZEN + 2)) {
            while (!frozen.value) {
                delay(QUICK_ANSWER_MS)
                if (watched.none { it.stillBusy }) return@withTimeoutOrNull false
            }
            true
        } ?: false
    }

    private fun ask(player: Watched) {
        player.answered = false
        player.handler.post { player.answered = true }
    }

    private fun check() {
        watched.removeAll { !it.thread.isAlive }
        for (player in watched) {
            if (player.answered) {
                player.missed = 0
                ask(player)
            } else {
                player.missed++
            }
        }
        val worst = watched.maxByOrNull { it.missed }
        if (worst != null && worst.missed >= MISSED_CHECKS_WHEN_FROZEN && !_frozen.value) {
            frozenAt = worst.thread.stackTrace.joinToString("\n") { "at $it" }
            Log.e(LOG_TAG, "player froze\n$frozenAt")
        }
        _frozen.value = worst != null && worst.missed >= MISSED_CHECKS_WHEN_FROZEN
        if (watched.isNotEmpty()) scheduleCheck()
    }

    private fun scheduleCheck() {
        main.removeCallbacks(checkPlayers)
        main.postDelayed(checkPlayers, CHECK_INTERVAL_MS)
    }
}

/** What to play once SWARM is open again. */
data class ResumeAfterRestart(
    val fingerprint: String,
    val positionSecs: Double,
    val startPaused: Boolean,
    /** Where the player hung, for the report to the server. */
    val frozenAt: String,
) {
    fun writeTo(intent: Intent) {
        intent.putExtra(EXTRA_FINGERPRINT, fingerprint)
            .putExtra(EXTRA_POSITION_SECS, positionSecs)
            .putExtra(EXTRA_START_PAUSED, startPaused)
            .putExtra(EXTRA_FROZEN_AT, frozenAt)
            .putExtra(EXTRA_RESTARTED_AT, SystemClock.elapsedRealtime())
    }

    companion object {
        private const val EXTRA_FINGERPRINT = "app.swarm.tv.extra.RESUME_FINGERPRINT"
        private const val EXTRA_POSITION_SECS = "app.swarm.tv.extra.RESUME_POSITION_SECS"
        private const val EXTRA_START_PAUSED = "app.swarm.tv.extra.RESUME_START_PAUSED"
        private const val EXTRA_FROZEN_AT = "app.swarm.tv.extra.RESUME_FROZEN_AT"
        private const val EXTRA_RESTARTED_AT = "app.swarm.tv.extra.RESTARTED_AT"

        /** Android hands an old intent back when it recreates the activity much later. */
        private const val VALID_FOR_MS = 60_000L

        fun readFrom(intent: Intent, nowMs: Long = SystemClock.elapsedRealtime()): ResumeAfterRestart? {
            val fingerprint = intent.getStringExtra(EXTRA_FINGERPRINT) ?: return null
            val restartedAt = intent.getLongExtra(EXTRA_RESTARTED_AT, Long.MIN_VALUE)
            if (restartedAt > nowMs || restartedAt < nowMs - VALID_FOR_MS) return null
            return ResumeAfterRestart(
                fingerprint,
                intent.getDoubleExtra(EXTRA_POSITION_SECS, 0.0),
                intent.getBooleanExtra(EXTRA_START_PAUSED, false),
                intent.getStringExtra(EXTRA_FROZEN_AT).orEmpty(),
            )
        }
    }
}

/**
 * Ends SWARM's process and opens it again. It runs in a process of its own (see
 * the manifest), because the app cannot start itself once it is gone.
 */
class RestartActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val processId = intent.getIntExtra(EXTRA_PROCESS_ID, -1).takeIf { it > 0 } ?: return finish()
        Process.killProcess(processId)
        // Android opens the app in the old process if that is still ending.
        val deadline = SystemClock.elapsedRealtime() + 1_000L
        while (File("/proc/$processId").exists() && SystemClock.elapsedRealtime() < deadline) SystemClock.sleep(20L)
        startActivity(
            Intent(this, MainActivity::class.java)
                .putExtras(intent)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK),
        )
        finish()
        Runtime.getRuntime().exit(0)
    }

    companion object {
        private const val EXTRA_PROCESS_ID = "app.swarm.tv.extra.PROCESS_ID"

        internal fun restart(context: Context, resume: ResumeAfterRestart) {
            Log.w(LOG_TAG, "restarting to resume at ${resume.positionSecs}s")
            val intent = Intent(context, RestartActivity::class.java)
                .putExtra(EXTRA_PROCESS_ID, Process.myPid())
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION)
            resume.writeTo(intent)
            context.startActivity(intent)
        }
    }
}
