package app.swarm.mobile.android

import android.app.Application
import app.swarm.mobile.AppModel
import app.swarm.mobile.BuildConfig
import app.swarm.mobile.platform.AndroidPlatform
import app.swarm.mobile.platform.AppBuild
import coil3.ImageLoader
import coil3.PlatformContext
import coil3.SingletonImageLoader
import coil3.disk.DiskCache
import coil3.memory.MemoryCache
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import okio.Path.Companion.toOkioPath

/** Where [MainActivity] finds the app. A test supplies its own. */
interface AppHolder {
    /** Null for the moment it takes to get ready. */
    val model: StateFlow<AppModel?>
}

/** Keeps the app's one [AppModel] for as long as the process lives, whatever happens to its window. */
class SwarmApplication : Application(), AppHolder, SingletonImageLoader.Factory {
    private val scope: CoroutineScope = MainScope()
    override val model = MutableStateFlow<AppModel?>(null)

    override fun onCreate() {
        super.onCreate()
        val build = AppBuild(
            versionName = BuildConfig.VERSION_NAME,
            description = "$packageName ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE}, ${BuildConfig.BUILD_TYPE})",
            serviceUrl = BuildConfig.SWARM_SERVICE_URL,
        )
        scope.launch { model.value = AppModel(AndroidPlatform.create(this@SwarmApplication, build, scope), scope, Dispatchers.Default) }
    }

    /** The same limits for artwork as on Fire TV. */
    override fun newImageLoader(context: PlatformContext): ImageLoader = ImageLoader.Builder(context)
        .memoryCache { MemoryCache.Builder().maxSizeBytes(48L * 1024 * 1024).build() }
        .diskCache {
            DiskCache.Builder().directory(cacheDir.resolve("artwork").toOkioPath()).maxSizeBytes(200L * 1024 * 1024).build()
        }
        .build()
}
