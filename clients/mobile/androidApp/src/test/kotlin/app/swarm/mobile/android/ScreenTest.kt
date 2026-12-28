/** The real [MainActivity] over a device, a service and servers that exist only in memory. */
package app.swarm.mobile.android

import android.app.Application
import android.os.Looper
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ApplicationProvider
import app.swarm.mobile.AppModel
import app.swarm.mobile.fakes.FakePlatform
import java.time.Duration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Rule
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf

class TestApplication : Application(), AppHolder {
    val platform = FakePlatform()
    val scope = MainScope()
    override val model = MutableStateFlow<AppModel?>(null)

    override fun onCreate() {
        super.onCreate()
        // Android makes an app's providers at launch, Robolectric when they are asked for. Compose finds its pictures through this one.
        contentResolver.acquireContentProviderClient("$packageName.resources.AndroidContextProvider")?.close()
    }
}

@RunWith(RobolectricTestRunner::class)
abstract class ScreenTest {
    @get:Rule
    val screen = createAndroidComposeRule<MainActivity>()

    private val app: TestApplication = ApplicationProvider.getApplicationContext()
    protected val platform = app.platform

    /** Starts the app on [platform] as it is now. */
    protected fun start(): AppModel {
        val model = AppModel(platform, app.scope, Dispatchers.Main)
        app.model.value = model
        screen.waitForIdle()
        return model
    }

    /** Lets time pass for the app, which is what waiting, polling and countdowns go by. */
    protected fun pass(seconds: Long) {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(seconds))
        // What a page runs itself goes by the page's own clock.
        screen.mainClock.advanceTimeBy(seconds * 1_000)
        screen.waitForIdle()
    }

    protected fun artwork(title: String) = screen.onAllNodesWithContentDescription(title).onFirst()
    protected fun press(label: String) = screen.onNodeWithText(label).performScrollTo().performClick()
    protected fun pressIcon(label: String) = screen.onNodeWithContentDescription(label).performClick()

    @After
    fun stopApp() = app.scope.cancel()
}
