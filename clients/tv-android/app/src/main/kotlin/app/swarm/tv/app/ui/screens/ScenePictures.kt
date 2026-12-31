/**
 * The small moving preview shown while someone rewinds or fast-forwards.
 *
 * The media server makes the pictures (`/frame/{entry}/{secs}`), so they work
 * for direct play and for converted streams alike, and this TV never opens a
 * second video decoder next to the one that is playing.
 */
package app.swarm.tv.app.ui.screens

import android.graphics.BitmapFactory
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.net.HttpURLConnection
import java.net.URL
import kotlin.math.abs
import kotlin.math.sign
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The server makes one picture per this many milliseconds. */
internal const val SCENE_PICTURE_STEP_MS = 5_000L

/** While the exact picture loads, one this close to the target stands in for it. */
internal const val SCENE_PICTURE_NEARBY_MS = 60_000L

/** Pictures fetched past the target, one per step, so the next presses show theirs at once. */
private const val STEPS_AHEAD = 4
private const val PARALLEL_LOADS = 3

/** At 320x180 in RGB_565 a picture takes 113 KB, so this is about 7 MB. */
private const val KEPT_PICTURES = 60

/** This many failures in a row with nothing to show for it mean the server cannot make pictures. */
private const val FAILURES_BEFORE_GIVING_UP = 3

/** Loads and picks the pictures of one title. Main thread only; [load] gets a position in milliseconds. */
internal class ScenePictures(private val load: suspend (positionMs: Long) -> ImageBitmap?) {
    private val pictures = object : LinkedHashMap<Long, ImageBitmap>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: Map.Entry<Long, ImageBitmap>) = size > KEPT_PICTURES
    }
    private val loading = mutableSetOf<Long>()
    private val failed = mutableSetOf<Long>()
    private var wanted: List<Long> = emptyList()
    private var target: Long? = null

    /** The picture for the current target, or the nearest one there is so far. */
    var shown by mutableStateOf<ImageBitmap?>(null)
        private set

    /** Follows the position being skipped to; null when nobody is skipping. */
    suspend fun follow(targets: Flow<Long?>) = coroutineScope {
        fun loadWanted() {
            if (pictures.isEmpty() && failed.size >= FAILURES_BEFORE_GIVING_UP) return
            for (position in wanted) {
                if (loading.size >= PARALLEL_LOADS) return
                if (position in pictures || position in failed || !loading.add(position)) continue
                launch {
                    val picture = try {
                        load(position)
                    } finally {
                        loading -= position
                    }
                    if (picture == null) failed += position else pictures[position] = picture
                    show()
                    loadWanted()
                }
            }
        }
        targets.collect { newTarget ->
            val direction = newTarget?.let { (it - (target ?: it)).sign } ?: 0
            target = newTarget
            wanted = newTarget?.let { picturesFor(it, direction) }.orEmpty()
            show()
            loadWanted()
        }
    }

    private fun show() {
        val position = target?.let(::scenePictureMs)
        shown = when {
            position == null -> null
            else -> pictures[position]
                ?: pictures.keys.minByOrNull { abs(it - position) }
                    ?.takeIf { abs(it - position) <= SCENE_PICTURE_NEARBY_MS }
                    ?.let { pictures[it] }
        }
    }
}

internal fun scenePictureMs(positionMs: Long): Long {
    val position = positionMs.coerceAtLeast(0L)
    return position - position % SCENE_PICTURE_STEP_MS
}

/** The target first, then what the next presses lead to. Until the [direction] is known, both ways. */
private fun picturesFor(targetMs: Long, direction: Int): List<Long> {
    val ahead = if (direction == 0) listOf(1, -1) else (1..STEPS_AHEAD).map { it * direction }
    return (listOf(0) + ahead)
        .map { targetMs + it * PLAYBACK_SEEK_STEP_MS }
        .filter { it >= 0L }
        .map(::scenePictureMs)
        .distinct()
}

/** Fetches one picture through the app's own proxy. Null for any failure: skipping works without pictures. */
internal suspend fun loadScenePicture(url: String): ImageBitmap? = withContext(Dispatchers.IO) {
    try {
        val connection = URL(url).openConnection() as HttpURLConnection
        connection.connectTimeout = 2_000
        connection.readTimeout = 12_000
        try {
            if (connection.responseCode != HttpURLConnection.HTTP_OK) return@withContext null
            val bytes = connection.inputStream.use { it.readBytes() }
            val options = BitmapFactory.Options().apply {
                inPreferredConfig = android.graphics.Bitmap.Config.RGB_565
            }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)?.asImageBitmap()
        } finally {
            connection.disconnect()
        }
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (_: java.io.IOException) {
        null
    }
}
