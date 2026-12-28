package app.swarm.tv.app.ui.components

import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle

/**
 * Runs [work] while [needed] and the app is in front. It starts over, so asks
 * at once, when the app returns to the front or the network comes back.
 */
@Composable
internal fun WhileInFront(needed: Boolean, work: suspend () -> Unit) {
    val context = LocalContext.current.applicationContext
    var networkReturns by remember { mutableIntStateOf(0) }
    DisposableEffect(context, needed) {
        val connectivity = context.getSystemService(ConnectivityManager::class.java)
        val main = Handler(Looper.getMainLooper())
        // Registering reports a network that is already up; that one is no news.
        var alreadyUp = connectivity?.activeNetwork != null
        var listening = needed && connectivity != null
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                main.post {
                    if (listening && !alreadyUp) networkReturns++
                    alreadyUp = false
                }
            }

            override fun onLost(network: Network) {
                main.post { alreadyUp = false }
            }
        }
        if (listening) connectivity?.registerDefaultNetworkCallback(callback)
        onDispose {
            if (listening) connectivity?.unregisterNetworkCallback(callback)
            listening = false
        }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(lifecycle, needed, networkReturns) {
        if (needed) lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { work() }
    }
}
