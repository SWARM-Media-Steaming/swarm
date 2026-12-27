package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.AndroidCatalogCache
import app.swarm.tv.app.data.AndroidClientNotificationStore
import app.swarm.tv.app.data.AndroidConnectionStore
import app.swarm.tv.app.data.AndroidDisconnectedServerStore
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.AndroidLanConnectionStore
import app.swarm.tv.app.data.AndroidLikedEntriesStore
import app.swarm.tv.app.data.AndroidWatchStateStore
import app.swarm.tv.app.data.AndroidWatchlistStore
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.app.data.db.AppDatabase
import app.swarm.tv.core.catalog.CatalogSession
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.CatalogManifest
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.proxy.PeerLoopbackProxy
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmDevicesResponse
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.rest.SwarmSummary
import app.swarm.tv.core.token.InMemoryTokenStore
import app.swarm.tv.core.transport.PeerConnection
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.time.Duration
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #781, security: "Save the last known server list if the app needs it to
 * find the saved library." That list is now read before anything else at
 * startup, and each server writes its own part of it: the SWARM service limits
 * the size of one metadata value, but not how many a server may add. Whatever a
 * server puts there, the app has to open again. The real view model and stores,
 * with only the SWARM service and the media server's wire faked.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class OversizedServerListTest {
    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val proxy = PeerLoopbackProxy.start()
    private val device = SwarmDevice(
        "server", "Den", DeviceType.SERVER, "cd".repeat(32), online = true,
        metadata = mapOf("peer_addr" to "192.168.1.2:8544"),
    )

    /** What the service lists; it can't be reached while this is null. */
    @Volatile private var listed: SwarmDevice? = null
    private val listsServed = AtomicInteger()

    private val service = MockWebServer().apply {
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                if (request.path?.endsWith("/devices") != true) return MockResponse().setResponseCode(404)
                val server = listed ?: return MockResponse().setResponseCode(503)
                    .setBody("""{"code":"unavailable","message":"try again later"}""")
                listsServed.incrementAndGet()
                return MockResponse().setBody(
                    SwarmJson.encodeToString(
                        SwarmDevicesResponse.serializer(),
                        SwarmDevicesResponse(SwarmSummary("swarm", "Den"), listOf(server)),
                    ),
                )
            }
        }
        start()
    }

    @After
    fun stop() {
        service.shutdown()
        proxy.close()
        closeDatabase()
    }

    /** The database is held for the life of the process, which tests share. */
    private fun closeDatabase() {
        val field = AppDatabase::class.java.getDeclaredField("instance").apply { isAccessible = true }
        (field.get(null) as AppDatabase?)?.close()
        field.set(null, null)
    }

    private fun startApp(): SwarmViewModel {
        val certificate = CertificateFactory.getInstance("X.509").generateCertificate(
            """
            -----BEGIN CERTIFICATE-----
            MIIBGjCBwgIJAMA7AJCfOZyTMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCnN3YXJt
            LXRlc3QwIBcNMjYxMjI0MTYxMjEyWhgPMjEyNjExMzAxNjEyMTJaMBUxEzARBgNV
            BAMMCnN3YXJtLXRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASVZnL9nJgP
            tdogoeESalEQ4u6QbDwqj96jcxzPcq8KuzoZW3lkv27Gv9wU6L+8yuh0+e+etbtT
            3tJAFkHJCBWLMAoGCCqGSM49BAMCA0cAMEQCIHygbAqwNidHWUFLpVg8kAudBL5W
            0vTCQKnyqyM1S+eYAiBov3i+CmXtH4UXxwLCnlF2oxRfYsQZiqImTzrcLO9lYA==
            -----END CERTIFICATE-----
            """.trimIndent().byteInputStream(),
        ) as X509Certificate
        val viewModel = SwarmViewModel(
            InMemoryTokenStore().also { runBlocking { it.save("token") } }, "machine", "ab".repeat(32), certificate,
            KeyPairGenerator.getInstance("EC").generateKeyPair().private,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
        // Replaced before startup gets past its first disk read.
        val connect = { _: SwarmDevice, _: X509Certificate, _: PrivateKey -> null as PeerConnection? }
        val session = CatalogSession::class.java.declaredConstructors.first { it.parameterCount == 8 }
            .also { it.isAccessible = true }
            .newInstance(proxy, AndroidCatalogCache(application), connect, { _: String -> }, null, 60_000L, 60_000L, 5_000L)
        ReflectionHelpers.setField(viewModel, "catalogSession", session)
        return viewModel
    }

    /** Runs the app until [condition] holds. False if that takes longer than [seconds]. */
    private fun runUntil(seconds: Long, condition: () -> Boolean): Boolean {
        val deadline = System.nanoTime() + seconds * 1_000_000_000L
        while (!condition()) {
            if (System.nanoTime() > deadline) return false
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(20))
            Thread.sleep(5)
        }
        return true
    }

    private fun close(viewModel: SwarmViewModel) {
        viewModel.viewModelScope.cancel()
        val served = System.nanoTime()
        runUntil(2) { System.nanoTime() - served > 200_000_000L }
        closeDatabase()
    }

    private fun savedServerNamed(name: String): Boolean =
        AppDatabase.getInstance(application).openHelper.readableDatabase
            .query("SELECT COUNT(*) FROM roster_server WHERE server_json LIKE '%$name%'")
            .use { it.moveToFirst() && it.getInt(0) > 0 }

    @Test
    fun `the app opens again whatever a server has put in its own entry`() {
        // Each key and value is within what the service accepts.
        val opened = mapOf("an ordinary entry" to 1, "an entry of 3 MB" to 3_000).mapValues { (_, keys) ->
            closeDatabase()
            runBlocking {
                AndroidConnectionStore(application).saveNewConnection(
                    service.url("/").toString().trimEnd('/'), "TV", "tv", SwarmSummary("swarm", "Den"),
                )
                AndroidCatalogCache(application).store(
                    device.deviceId, CatalogManifest("v1", listOf(CatalogEntry("a", "fp-a", MediaKind.MOVIE, "Alpha", size = 1))),
                )
            }
            listed = device.copy(
                name = "Den $keys",
                metadata = device.metadata + (1..keys).associate { "note-$it" to "x".repeat(1_000) },
            )
            listsServed.set(0)
            val before = startApp()
            check(runUntil(20) { listsServed.get() > 0 }) { "the server list was never asked for" }
            // An app that refuses to keep such an entry never saves it, which is fine too.
            runUntil(5) { savedServerNamed("Den $keys") }
            close(before)

            // The service being down, or the server gone from it, makes no difference to what is saved.
            listed = null
            val after = startApp()
            runUntil(10) { after.state.value != UiState.Loading }.also { close(after) }
        }
        assertEquals(mapOf("an ordinary entry" to true, "an entry of 3 MB" to true), opened)
    }
}
