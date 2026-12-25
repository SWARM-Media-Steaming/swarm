package app.swarm.tv.app.data

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Build
import android.os.Environment
import android.os.Process
import android.os.StatFs
import android.os.SystemClock
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

private const val RECENT_LOG_LINE_COUNT = 200

/**
 * Captures details that are only available from Android at runtime. Logcat is
 * deliberately read from the app process rather than requiring READ_LOGS;
 * modern Android/Fire OS permits an app to see its own UID's output. The
 * bounded tail leaves ample room under the peer protocol's 64 KiB request
 * header limit after JSON escaping.
 */
class AndroidProblemReportDiagnostics(
    context: Context,
    /** Package, version and build type of the app this runs in. */
    private val appDescription: String,
) : ProblemReportDiagnostics {
    private val appContext = context.applicationContext

    override fun collect(): String = buildString {
        appendLine("Client runtime")
        field("captured_at", formatTimestamp(System.currentTimeMillis()))
        field("app", appDescription)
        field("device_uptime_secs", SystemClock.elapsedRealtime() / 1_000)
        field("process_uptime_secs", (SystemClock.elapsedRealtime() - Process.getStartElapsedRealtime()) / 1_000)
        field("device", listOf(Build.MANUFACTURER, Build.MODEL, Build.DEVICE, Build.PRODUCT).joinToString(" / "))
        field("os", "Android ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT}, build ${Build.DISPLAY})")
        field("abis", Build.SUPPORTED_ABIS.joinToString())
        field("locale", appContext.resources.configuration.locales[0].toLanguageTag())
        field("timezone", TimeZone.getDefault().id)

        runCatching {
            val metrics = appContext.resources.displayMetrics
            field("display", "${metrics.widthPixels}x${metrics.heightPixels} px, ${metrics.densityDpi} dpi")
        }.onFailure { field("display", "unavailable (${it.javaClass.simpleName})") }

        runCatching {
            val manager = appContext.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
            val system = ActivityManager.MemoryInfo().also(manager::getMemoryInfo)
            val runtime = Runtime.getRuntime()
            field(
                "memory",
                "system_available=${system.availMem}; system_total=${system.totalMem}; low=${system.lowMemory}; " +
                    "app_used=${runtime.totalMemory() - runtime.freeMemory()}; app_max=${runtime.maxMemory()}",
            )
        }.onFailure { field("memory", "unavailable (${it.javaClass.simpleName})") }

        runCatching {
            val stats = StatFs(Environment.getDataDirectory().absolutePath)
            field("storage", "available=${stats.availableBytes}; total=${stats.totalBytes}")
        }.onFailure { field("storage", "unavailable (${it.javaClass.simpleName})") }

        runCatching {
            val manager = appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            val capabilities = manager.getNetworkCapabilities(manager.activeNetwork)
            val transports = buildList {
                if (capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true) add("ethernet")
                if (capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true) add("wifi")
                if (capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true) add("cellular")
                if (capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true) add("vpn")
            }
            field(
                "network",
                "transport=${transports.ifEmpty { listOf("none") }.joinToString("+")}; " +
                    "validated=${capabilities?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true}; " +
                    "metered=${manager.isActiveNetworkMetered}; " +
                    "down_kbps=${capabilities?.linkDownstreamBandwidthKbps ?: 0}; " +
                    "up_kbps=${capabilities?.linkUpstreamBandwidthKbps ?: 0}",
            )
        }.onFailure { field("network", "unavailable (${it.javaClass.simpleName})") }

        runCatching {
            val battery = appContext.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            val level = battery?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
            val scale = battery?.getIntExtra(BatteryManager.EXTRA_SCALE, -1) ?: -1
            val status = battery?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
            val percent = if (level >= 0 && scale > 0) level * 100 / scale else -1
            val charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
            field("battery", "percent=$percent; charging=$charging")
        }.onFailure { field("battery", "unavailable (${it.javaClass.simpleName})") }

        appendLine()
        appendLine("Recent application logs (newest ${RECENT_LOG_LINE_COUNT} lines requested)")
        append(readRecentLogs())
    }.trimEnd()

    private fun readRecentLogs(): String {
        val commands = listOf(
            listOf("logcat", "-d", "-v", "threadtime", "--pid=${Process.myPid()}", "-t", RECENT_LOG_LINE_COUNT.toString()),
            listOf("logcat", "-d", "-v", "threadtime", "-t", RECENT_LOG_LINE_COUNT.toString()),
        )
        var failure = "logcat unavailable"
        for (command in commands) {
            val result = runCatching { runLogcat(command) }
                .onFailure { failure = "logcat unavailable (${it.javaClass.simpleName})" }
                .getOrNull() ?: continue
            if (result.exitCode == 0) {
                return sanitizeAndBoundRecentLogs(result.output).ifBlank { "<no readable application log entries>" }
            }
            failure = "logcat exited ${result.exitCode}"
        }
        return "<$failure>"
    }

    private fun runLogcat(command: List<String>): LogcatResult {
        val process = ProcessBuilder(command).redirectErrorStream(true).start()
        return try {
            val output = process.inputStream.bufferedReader().use { it.readText() }
            LogcatResult(process.waitFor(), output)
        } finally {
            process.destroy()
        }
    }

    private data class LogcatResult(val exitCode: Int, val output: String)
}

private fun formatTimestamp(timestampMs: Long): String =
    SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.US).apply {
        timeZone = TimeZone.getTimeZone("UTC")
    }.format(Date(timestampMs))
