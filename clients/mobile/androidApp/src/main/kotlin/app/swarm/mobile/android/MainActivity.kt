package app.swarm.mobile.android

import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import app.swarm.mobile.ui.SwarmApp
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** A window onto the app. It holds nothing, so it can be closed and made again at any time. */
class MainActivity : ComponentActivity() {
    private val model get() = (application as AppHolder).model

    override fun onCreate(savedInstanceState: Bundle?) {
        val clear = SystemBarStyle.dark(Color.TRANSPARENT)
        enableEdgeToEdge(statusBarStyle = clear, navigationBarStyle = clear)
        super.onCreate(savedInstanceState)
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) { model.filterNotNull().first().enterForeground() }
        }
        setContent {
            val ready by model.collectAsState()
            ready?.let { app ->
                val canGoBack by app.canGoBack.collectAsState()
                SwarmApp(app)
                BackHandler(canGoBack) { app.back() }
            }
        }
    }

    override fun onStop() {
        super.onStop()
        // A window that is only being made again never left the screen.
        if (!isChangingConfigurations) model.value?.enterBackground()
    }
}
