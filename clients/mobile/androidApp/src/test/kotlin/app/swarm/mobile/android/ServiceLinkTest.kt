/** The real [AndroidServerTransport] against a stand-in SWARM service, across a change of network. */
package app.swarm.mobile.android

import androidx.test.core.app.ApplicationProvider
import app.swarm.mobile.platform.NetworkMonitor
import app.swarm.mobile.platform.NetworkState
import app.swarm.mobile.platform.AndroidServerTransport
import app.swarm.mobile.platform.ServiceLink
import app.swarm.tv.app.data.ClientIdentity
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.signal.SignalMessage
import java.math.BigInteger
import java.net.DatagramSocket
import java.security.KeyPairGenerator
import java.security.spec.ECGenParameterSpec
import java.util.Date
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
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
import org.junit.After
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

private const val ANSWER_WAIT_SECS = 30L

@RunWith(RobolectricTestRunner::class)
class ServiceLinkTest {
    /** Each link the app opened, as the `hello` it sent. */
    private val hellos = LinkedBlockingQueue<SignalMessage.Hello>()

    /** Each offer the service got, as the number of the link it arrived on. */
    private val offers = LinkedBlockingQueue<Int>()

    /** Never answers UDP, so the address check times out the way a blocked network's does. */
    private val reflector = DatagramSocket(0)

    /**
     * The first link behaves like one left on a network that is gone: offers
     * sent on it get no answer and it never reports that it closed. Later ones
     * answer that the server is offline.
     */
    private val service = MockWebServer().apply {
        var links = 0
        dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val link = ++links
                return MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        when (val message = SwarmJson.decodeFromString<SignalMessage>(text)) {
                            is SignalMessage.Hello -> {
                                hellos.put(message)
                                webSocket.reply(SignalMessage.HelloAck("$link", "203.0.113.7:4000", listOf(reflector.localPort)))
                            }
                            is SignalMessage.Signal -> {
                                offers.put(link)
                                if (link > 1) webSocket.reply(SignalMessage.Error("peer_offline", "offline"))
                            }
                            else -> {}
                        }
                    }
                })
            }
        }
        start()
    }

    private fun WebSocket.reply(message: SignalMessage) {
        send(SwarmJson.encodeToString<SignalMessage>(message))
    }

    private val scope = CoroutineScope(Dispatchers.Default)
    private val transport = AndroidServerTransport(
        ApplicationProvider.getApplicationContext(),
        "http://localhost:${service.port}",
        object : NetworkMonitor {
            override val state = MutableStateFlow(NetworkState(online = true, mobileData = false, id = "home"))
        },
        identity(),
        CapabilityProfile.fireTvBaseline(),
        scope,
    )
    private val away = SwarmDevice("studio", "Studio", DeviceType.SERVER, "a".repeat(64), online = true)

    @After
    fun tearDown() {
        transport.unlinkFromService()
        scope.cancel()
        reflector.close()
        // The first link is still open on purpose, which this reports as a failure.
        runCatching { service.shutdown() }
    }

    @Test
    fun `the next connection after a network change opens a new link for the same device`() = runBlocking<Unit> {
        assertEquals(ServiceLink.CONNECTED, transport.linkToService("token", "phone"))

        // Nothing asks for a new link, as when the app was in the background and came back.
        transport.dropConnections()
        assertFalse(transport.canReach(away))

        assertEquals(2, offers.poll(ANSWER_WAIT_SECS, TimeUnit.SECONDS))
        val (first, second) = hellos.toList()
        assertEquals(first.accessToken to first.deviceId, second.accessToken to second.deviceId)
    }

    @Test
    fun `an attempt under way when the network changes moves to a new link instead of waiting`() = runBlocking<Unit> {
        transport.linkToService("token", "phone")
        val attempt = async(Dispatchers.Default) { transport.canReach(away) }
        assertEquals(1, offers.poll(ANSWER_WAIT_SECS, TimeUnit.SECONDS))

        transport.dropConnections()

        // Well inside the ten seconds an unanswered offer is waited for.
        withTimeout(8_000) { attempt.await() }
        assertEquals(2, offers.poll(ANSWER_WAIT_SECS, TimeUnit.SECONDS))
        assertEquals(true, transport.lastAttempt("studio")?.listedOffline)
    }

    private fun identity(): ClientIdentity {
        val keys = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
        val name = X500Name("CN=swarm-test-phone")
        val now = System.currentTimeMillis()
        val certificate = JcaX509CertificateConverter().getCertificate(
            JcaX509v3CertificateBuilder(name, BigInteger.ONE, Date(now - 60_000), Date(now + 3_600_000), name, keys.public)
                .build(JcaContentSignerBuilder("SHA256withECDSA").build(keys.private)),
        )
        return ClientIdentity("b".repeat(64), certificate, keys.private)
    }
}
