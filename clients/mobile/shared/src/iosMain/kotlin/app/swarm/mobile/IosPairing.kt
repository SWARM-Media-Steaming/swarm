package app.swarm.mobile

import app.swarm.mobile.platform.ServerDiscovery
import app.swarm.tv.app.data.*
import app.swarm.tv.core.rest.SwarmJson
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*

class IosDiscovery internal constructor(private val native: IosNative) : ServerDiscovery {
    private val found = MutableStateFlow<List<LanServer>>(emptyList())
    private val warning = MutableStateFlow<String?>(null)
    override val servers = found.asStateFlow()
    override val problem = warning.asStateFlow()

    override fun start() = native.browse(this)
    override fun stop() {
        native.browse(null)
        found.value = emptyList()
    }

    fun denied() {
        warning.value = "Local network access is off, so SWARM can't find a server at home. Allow it in Settings → Privacy & Security → Local Network → SWARM."
    }

    fun found(name: String, host: String, peer: Int, pair: Int, fingerprint: String) {
        val pin = fingerprint.lowercase()
        if (!isCertFingerprint(pin) || peer !in 1..65535 || pair !in 1..65535) return
        val server = LanServer(pin, name.take(120).ifBlank { "SWARM Server" }, host, peer, pair, pin)
        warning.value = null
        found.value = found.value.filterNot { it.certFingerprint == pin } + server
    }

    fun lost(fingerprint: String) {
        found.value = found.value.filterNot { it.certFingerprint == fingerprint.lowercase() }
    }
}

@Serializable
private data class PairReply(
    val ok: Boolean,
    val serverName: String? = null,
    val serverFingerprint: String? = null,
    val peerPort: Int? = null,
    val pairPort: Int? = null,
    val code: String? = null,
    val activationId: String? = null,
    val pollToken: String? = null,
    val expiresInSeconds: Long = 300,
    val status: String? = null,
)

internal class IosPairing(private val native: IosNative) : LanPairing {
    private suspend fun <T> exchange(
        host: String,
        port: Int,
        request: JsonObject,
        parse: (PairReply) -> T,
    ): Result<T> = try {
        val address = if (':' in host) "[$host]:$port" else "$host:$port"
        val reply = native.ask("pair", address, request.toString(), 6_000)
        val response = SwarmJson.decodeFromJsonElement<PairReply>(reply.result)
        require(response.ok)
        Result.success(parse(response))
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (error: Exception) {
        Result.failure(Exception("Couldn't reach that server. Check its address and allow SWARM to use the local network in Settings."))
    }

    override suspend fun fetchServerInfo(host: String, port: Int) =
        exchange(host, port, buildJsonObject { put("action", "info") }) { info ->
            val pin = info.serverFingerprint.orEmpty().lowercase()
            val peer = info.peerPort ?: port
            val pair = info.pairPort ?: port
            require(isCertFingerprint(pin) && peer in 1..65535 && pair in 1..65535)
            LanServer(pin, info.serverName.orEmpty().take(120).ifBlank { "SWARM Server" }, host, peer, pair, pin)
        }

    override suspend fun beginPairing(server: LanServer, deviceName: String, fingerprint: String) =
        exchange(server.host, server.pairingPort, buildJsonObject {
            put("action", "begin")
            put("name", deviceName)
            put("fingerprint", fingerprint)
        }) { response ->
            val code = requireNotNull(response.code)
            require(code.length == 8 && code.all { it in '0'..'9' })
            LanPairingActivation(
                server.certFingerprint, code, requireNotNull(response.activationId),
                requireNotNull(response.pollToken), response.expiresInSeconds,
            )
        }

    override suspend fun pollPairing(server: LanServer, activation: LanPairingActivation) =
        exchange(server.host, server.pairingPort, buildJsonObject {
            put("action", "poll")
            put("activation_id", activation.activationId)
            put("poll_token", activation.pollToken)
        }) { requireNotNull(it.status) }
}
