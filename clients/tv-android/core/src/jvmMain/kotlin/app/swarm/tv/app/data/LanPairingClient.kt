/** [LanPairing] over the media server's plain TCP pairing port. */
package app.swarm.tv.app.data

import app.swarm.tv.core.rest.SwarmJson
import java.io.InputStream
import java.net.InetSocketAddress
import java.net.Socket
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString

private const val TIMEOUT_MS = 5_000

/** A pairing reply is a few hundred bytes. Whatever answers on an address is
 * not trusted yet, so it doesn't get to fill this device's memory either. */
private const val MAX_REPLY_BYTES = 64 * 1024

/** [deviceWord] names this kind of device in messages, such as "TV" or "device". */
class LanPairingClient(private val deviceWord: String = "TV") : LanPairing {

    override suspend fun fetchServerInfo(host: String, port: Int): Result<LanServer> =
        withContext(Dispatchers.IO) {
            runCatching {
                val response = exchange(host, port, LanPairRequest(action = "info"))
                if (!response.ok) {
                    error(response.error ?: "The media server refused the request.")
                }
                val fingerprint = response.serverFingerprint?.lowercase()
                if (fingerprint == null || !isCertFingerprint(fingerprint)) {
                    error("That address did not answer like a SWARM media server.")
                }
                val peerPort = response.peerPort ?: port
                val pairingPort = response.pairingPort ?: port
                if (peerPort !in 1..65535 || pairingPort !in 1..65535) {
                    error("That address did not answer like a SWARM media server.")
                }
                LanServer(
                    serviceName = "manual:$host:$port",
                    name = response.serverName?.takeIf { it.isNotBlank() } ?: host,
                    host = host,
                    peerPort = peerPort,
                    pairingPort = pairingPort,
                    certFingerprint = fingerprint,
                )
            }
        }

    override suspend fun beginPairing(
        server: LanServer,
        deviceName: String,
        fingerprint: String,
    ): Result<LanPairingActivation> = begin(
        server,
        LanPairRequest(action = "begin", name = deviceName, fingerprint = fingerprint),
    )

    suspend fun beginTestingPairing(
        server: LanServer,
        deviceName: String,
        fingerprint: String,
        testingToken: String?,
    ): Result<LanPairingActivation> = begin(
        server,
        LanPairRequest(
            action = "begin_testing",
            name = deviceName,
            fingerprint = fingerprint,
            testingToken = testingToken,
        ),
    )

    private suspend fun begin(server: LanServer, request: LanPairRequest): Result<LanPairingActivation> =
        withContext(Dispatchers.IO) {
            runCatching {
                val response = exchange(server.host, server.pairingPort, request)
                requireSuccessful(response)
                LanPairingActivation(
                    serverFingerprint = server.certFingerprint,
                    code = response.code ?: error("The media server did not return an activation code."),
                    activationId = response.activationId ?: error("The media server returned an incomplete activation."),
                    pollToken = response.pollToken ?: error("The media server returned an incomplete activation."),
                    expiresInSeconds = response.expiresInSeconds ?: 300,
                    status = response.status ?: "pending",
                )
            }
        }

    override suspend fun pollPairing(server: LanServer, activation: LanPairingActivation): Result<String> =
        withContext(Dispatchers.IO) {
            runCatching {
                val response = exchange(
                    server.host,
                    server.pairingPort,
                    LanPairRequest(
                        action = "poll",
                        activationId = activation.activationId,
                        pollToken = activation.pollToken,
                    ),
                )
                requireSuccessful(response)
                response.status ?: error("The media server returned no activation status.")
            }
        }

    suspend fun endTestingPairing(server: LanServer, activation: LanPairingActivation): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val response = exchange(
                    server.host,
                    server.pairingPort,
                    LanPairRequest(
                        action = "end_testing",
                        activationId = activation.activationId,
                        pollToken = activation.pollToken,
                    ),
                )
                requireSuccessful(response)
                check(response.status == "ended") { "The media server did not end testing authorization." }
            }
        }

    private fun exchange(host: String, port: Int, request: LanPairRequest): LanPairResponse =
        Socket().use { socket ->
            socket.connect(InetSocketAddress(host, port), TIMEOUT_MS)
            socket.soTimeout = TIMEOUT_MS
            val writer = socket.getOutputStream().bufferedWriter()
            writer.write(SwarmJson.encodeToString(request))
            writer.newLine()
            writer.flush()
            val reply = readReply(socket.getInputStream().buffered())
            try {
                SwarmJson.decodeFromString(reply)
            } catch (e: SerializationException) {
                // The library's message quotes the reply, which can hold a poll token.
                error("That address did not answer like a SWARM media server.")
            }
        }

    private fun readReply(input: InputStream): String {
        val line = java.io.ByteArrayOutputStream()
        while (true) {
            val byte = input.read()
            if (byte < 0 && line.size() == 0) error("The media server closed the activation connection.")
            if (byte < 0 || byte == '\n'.code) return line.toString("UTF-8")
            if (line.size() >= MAX_REPLY_BYTES) error("That address did not answer like a SWARM media server.")
            line.write(byte)
        }
    }

    private fun requireSuccessful(response: LanPairResponse) {
        if (response.ok) return
        val message = when (response.error) {
            "not_lan" -> "The media server did not recognize this as a local-network connection."
            "too_many_pending_activations" ->
                "The media server has too many pending $deviceWord approvals. Try again shortly."
            "testing_unavailable" -> "That media server does not support debug testing mode."
            "invalid_testing_activation" -> "The media server no longer recognizes this testing session."
            else -> "The media server rejected the LAN activation request."
        }
        error(message)
    }
}

@Serializable
private data class LanPairRequest(
    val action: String,
    val name: String? = null,
    val fingerprint: String? = null,
    @SerialName("activation_id") val activationId: String? = null,
    @SerialName("poll_token") val pollToken: String? = null,
    @SerialName("testing_token") val testingToken: String? = null,
)

@Serializable
private data class LanPairResponse(
    val ok: Boolean,
    val error: String? = null,
    val code: String? = null,
    @SerialName("activation_id") val activationId: String? = null,
    @SerialName("poll_token") val pollToken: String? = null,
    @SerialName("expires_in_seconds") val expiresInSeconds: Long? = null,
    val status: String? = null,
    // Present only on the `info` action: the same fields the mDNS TXT record
    // carries. All optional so old servers (which lack the action) still
    // decode; `ignoreUnknownKeys` covers the reverse direction.
    @SerialName("server_name") val serverName: String? = null,
    @SerialName("server_fingerprint") val serverFingerprint: String? = null,
    @SerialName("peer_port") val peerPort: Int? = null,
    @SerialName("pair_port") val pairingPort: Int? = null,
    @SerialName("http_media_port") val httpMediaPort: Int? = null,
)
