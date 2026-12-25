/** Video, with the picture as a view that can come and go. */
package app.swarm.mobile.playback

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.view.ViewGroup.LayoutParams
import androidx.annotation.OptIn
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.PlayerView
import app.swarm.mobile.platform.VideoEngine
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map

class PictureEngine(context: Context, scope: CoroutineScope) :
    ExoEngine(context, scope, C.AUDIO_CONTENT_TYPE_MOVIE), VideoEngine {

    @OptIn(UnstableApi::class)
    @Composable
    override fun Picture(modifier: Modifier, fullScreen: Boolean, turnToLandscape: Boolean) {
        val playing by remember { status.map { it.playing }.distinctUntilChanged() }.collectAsState(false)
        AndroidView(
            factory = { context ->
                PlayerView(context).apply {
                    layoutParams = LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT)
                    useController = false
                    isFocusable = false
                    setShutterBackgroundColor(android.graphics.Color.BLACK)
                }
            },
            modifier = modifier,
            // The player outlives the view: a new one picks up where the last one was.
            update = {
                it.player = player
                it.keepScreenOn = playing
            },
            onRelease = { it.player = null },
        )
        val activity = LocalContext.current.activity() ?: return
        DisposableEffect(activity, fullScreen) {
            val bars = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
            if (fullScreen) {
                bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                bars.hide(WindowInsetsCompat.Type.systemBars())
            }
            onDispose { bars.show(WindowInsetsCompat.Type.systemBars()) }
        }
        DisposableEffect(activity, turnToLandscape) {
            if (turnToLandscape) activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            onDispose { activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED }
        }
    }
}

private tailrec fun Context.activity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.activity()
    else -> null
}
