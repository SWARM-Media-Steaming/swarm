package app.swarm.mobile.android

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import app.swarm.mobile.AppModel
import app.swarm.mobile.data.Membership
import app.swarm.mobile.fakes.CABIN
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.platform.AndroidServerTransport
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.platform.ServerTransport
import app.swarm.tv.app.data.ClientIdentity
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import app.swarm.tv.core.rest.SwarmSummary
import java.math.BigInteger
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.security.KeyPairGenerator
import java.util.Date
import kotlin.concurrent.thread
import kotlin.test.assertEquals
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.bouncycastle.asn1.x500.X500Name
import org.bouncycastle.cert.jcajce.JcaX509CertificateConverter
import org.bouncycastle.cert.jcajce.JcaX509v3CertificateBuilder
import org.bouncycastle.operator.jcajce.JcaContentSignerBuilder
import org.json.JSONObject
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Issue #709, connection failures: "Server is off" is `"{server}" is offline. Check that the
 * computer is on and SWARM Server is running.` and "Not approved any more" is only for "Server or
 * service refuses this device". My Servers: "adding, removing or losing one never affects the others."
 *
 * The app's real connection code runs here against a stand-in SWARM service and reflector.
 */
@RunWith(RobolectricTestRunner::class)
class HomeOnlyServerReasonTest {
    /** Answers as apps/stun-server's ws.rs does: it never heard of a server that was only approved at home. */
    private class Service : AutoCloseable {
        private val reflector = DatagramSocket(0)
        private val web = MockWebServer()
        val url: String get() = web.url("/").toString()

        init {
            thread(isDaemon = true) {
                runCatching {
                    while (true) {
                        val asked = DatagramPacket(ByteArray(512), 512).also(reflector::receive)
                        val answer = """{"ip":"203.0.113.9","port":${asked.port}}""".toByteArray()
                        reflector.send(DatagramPacket(answer, answer.size, asked.socketAddress))
                    }
                }
            }
            web.dispatcher = object : Dispatcher() {
                override fun dispatch(request: RecordedRequest) = MockResponse().withWebSocketUpgrade(
                    object : WebSocketListener() {
                        override fun onMessage(webSocket: WebSocket, text: String) {
                            val message = JSONObject(text)
                            when (message.getString("type")) {
                                "hello" -> webSocket.send(
                                    """{"type":"hello_ack","session_id":"s","observed_addr":"203.0.113.9:1",""" +
                                        """"reflector_ports":[${reflector.localPort}]}""",
                                )
                                "signal" -> {
                                    val known = message.getString("to") == CABIN.deviceId
                                    val code = if (known) "peer_offline" else "not_swarm_mates"
                                    webSocket.send("""{"type":"error","code":"$code","message":"refused"}""")
                                }
                            }
                        }
                    },
                )
            }
            web.start()
        }

        override fun close() {
            reflector.close()
            web.shutdown()
        }
    }

    private fun identity(): ClientIdentity {
        val keys = KeyPairGenerator.getInstance("EC").apply { initialize(256) }.generateKeyPair()
        val name = X500Name("CN=phone")
        val certificate = JcaX509v3CertificateBuilder(name, BigInteger.ONE, Date(0), Date(4_000_000_000_000), name, keys.public)
            .build(JcaContentSignerBuilder("SHA256withECDSA").build(keys.private))
        return ClientIdentity("a".repeat(64), JcaX509CertificateConverter().getCertificate(certificate), keys.private)
    }

    private fun reasonForStudio(alsoUsesCabin: Boolean): String = Service().use { service ->
        val fake = FakePlatform()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default.limitedParallelism(1))
        val real = AndroidServerTransport(
            ApplicationProvider.getApplicationContext<Context>(),
            service.url,
            fake.network,
            identity(),
            fake.device.capabilities,
            scope,
        )
        val platform = object : Platform by fake {
            override val servers: ServerTransport = real
        }
        try {
            runBlocking {
                val model = AppModel(platform, scope, Dispatchers.Default)
                if (alsoUsesCabin) {
                    fake.tokens.save("token")
                    fake.service.lists["cabin-list"] = listOf(CABIN.copy(online = false, metadata = emptyMap()))
                    model.saved.membership.value = Membership("phone", listOf(SwarmSummary("cabin-list", "Cabin")))
                }
                // Nothing listens there: the computer is off.
                val unused = DatagramSocket(0).use { it.localPort }
                model.saved.homeServers.value = listOf(STUDIO.copy(host = "127.0.0.1", peerPort = unused))
                model.refresh()
                withTimeout(90_000) {
                    model.servers.rows.mapNotNull { rows -> rows.firstOrNull { it.name == STUDIO.name }?.problem }.first()
                }
            }
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun `a server approved at home that is off is called offline whatever other servers this device uses`() {
        val offline = connectionFailureMessage(ConnectionFailure.SERVER_OFF, STUDIO.name)
        listOf(
            "the only server" to false,
            "beside one added with a SWARM code" to true,
        ).forEach { (label, alsoUsesCabin) -> assertEquals(offline, reasonForStudio(alsoUsesCabin), label) }
    }
}
