/**
 * The code a device shows until a server lets it in. The SWARM service gives
 * one that any server takes, at home or away. While the service can't, a
 * server on this network gives one that only it takes.
 */
package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.ActivationStatus
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.SwarmSummary
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** The part of the SWARM service that hands out codes. */
interface CodeService {
    /** [accessToken] is this device's sign-in, if it has one, so the new server joins the ones it already uses. */
    suspend fun createActivation(device: DeviceRegistration, accessToken: String?): CreateActivationResponse
    suspend fun activationStatus(activationId: String, pollToken: String): ActivationStatusResponse
}

/** What to show. With nothing set, a code is on its way. */
data class ServerCode(
    val code: String? = null,
    /** The only server that takes this code. Null when any does. */
    val serverName: String? = null,
    val unavailable: Boolean = false,
    /** A server took the code, and this device is connecting to it. */
    val approved: Boolean = false,
) {
    val instructions: String
        get() = "Enter this code in SWARM Server under My Devices, or at stun.swarm-media.tv." +
            serverName?.let { " It is for \"$it\"." }.orEmpty()
}

const val CODE_ON_ITS_WAY = "Getting a code…"
const val CODE_WAITING = "Waiting for approval. When this code runs out, a new one appears here."
const val CODE_APPROVED = "Approved! Connecting to your server…"
const val CODE_UNAVAILABLE = "Can't get a code right now. Check your internet connection. SWARM keeps trying."

fun addServerLabel(hasServers: Boolean): String = if (hasServers) "Add another server" else "Add a server"

/** A server let this device in. */
sealed interface ServerApproval {
    data class ThroughService(
        val accessToken: String,
        val deviceId: String,
        val swarm: SwarmSummary,
        /** The sign-in this device already had still counts, and so do the servers approved for it. */
        val keepsOthers: Boolean,
    ) : ServerApproval

    data class AtHome(val server: LanServer) : ServerApproval
}

private const val POLL_MS = 2_000L

/** A device can lose its network for a moment while its owner walks to the computer. */
private const val MAX_POLL_FAILURES = 15
private const val RETRY_FIRST_MS = 5_000L
private const val RETRY_MAX_MS = 60_000L

class ServerCodes(
    private val pairing: LanPairing,
    private val registration: () -> DeviceRegistration,
    /** Servers on this network that haven't let this device in. The current list first, then every change. */
    private val nearby: Flow<List<LanServer>>,
    private val service: () -> CodeService?,
    private val accessToken: suspend () -> String?,
) {
    private sealed class Issued(val shown: ServerCode) {
        class ByService(
            val service: CodeService,
            val activation: CreateActivationResponse,
            /** This device's sign-in when it asked, and the one the service accepted. */
            val askedAs: String?,
            val acceptedAs: String?,
        ) : Issued(ServerCode(activation.code))

        class ByServer(val server: LanServer, val activation: LanPairingActivation) :
            Issued(ServerCode(activation.code, server.name))
    }

    private sealed interface Outcome {
        class Approved(val by: ServerApproval) : Outcome
        data object Expired : Outcome
        data object Lost : Outcome
    }

    private val shown = MutableStateFlow(ServerCode())
    val current: StateFlow<ServerCode> = shown.asStateFlow()

    /** Kept when the screen goes away, so coming back shows the same code. The service only gives out so many an hour. */
    private var issued: Issued? = null

    /**
     * Keeps a code that works in [current] until a server takes one, then runs
     * [onApproved] and returns. Run it for as long as the code can be seen.
     */
    suspend fun showUntilApproved(onApproved: suspend (ServerApproval) -> Unit) {
        var retryIn = RETRY_FIRST_MS
        while (true) {
            val kept = issued?.takeIf { it !is Issued.ByService || it.askedAs == accessToken() }
            val code = kept ?: run {
                shown.value = ServerCode()
                newCode().also { issued = it }
            }
            shown.value = code.shown
            when (val outcome = follow(code, isNew = kept == null)) {
                is Outcome.Approved -> return withContext(NonCancellable) {
                    issued = null
                    val approved = ServerCode(approved = true)
                    shown.value = approved
                    onApproved(outcome.by)
                    // Unless the screen was opened again meanwhile and has a new code.
                    shown.compareAndSet(approved, ServerCode())
                }
                Outcome.Expired -> {
                    issued = null
                    retryIn = RETRY_FIRST_MS
                }
                Outcome.Lost -> {
                    issued = null
                    shown.value = ServerCode(unavailable = true)
                    delay(retryIn)
                    retryIn = (retryIn * 2).coerceAtMost(RETRY_MAX_MS)
                }
            }
        }
    }

    private suspend fun newCode(): Issued {
        var retryIn = RETRY_FIRST_MS
        while (true) {
            (fromService() ?: fromServer(nearby.first()))?.let { return it }
            shown.value = ServerCode(unavailable = true)
            val asked = nearby.first()
            // A server that turns up meanwhile is asked at once.
            val turnedUp = withTimeoutOrNull(retryIn) { nearby.first { (it - asked.toSet()).isNotEmpty() } }
            turnedUp?.let { fromServer(it - asked.toSet()) }?.let { return it }
            retryIn = (retryIn * 2).coerceAtMost(RETRY_MAX_MS)
        }
    }

    private suspend fun fromService(): Issued? {
        val service = service() ?: return null
        val token = accessToken()
        return try {
            Issued.ByService(service, service.createActivation(registration(), token), token, token)
        } catch (error: StunClientError) {
            // The service no longer knows this device, or knows it only as a demo
            // viewer, who can't add a server. Either way it starts over.
            if (token == null || !error.isUnauthorized) return null
            try {
                Issued.ByService(service, service.createActivation(registration(), null), token, null)
            } catch (_: StunClientError) {
                null
            }
        }
    }

    private suspend fun fromServer(servers: List<LanServer>): Issued? {
        val device = registration()
        return servers.firstNotNullOfOrNull { server ->
            pairing.beginPairing(server, device.name, device.certFingerprint).getOrNull()
                ?.let { Issued.ByServer(server, it) }
        }
    }

    private suspend fun follow(code: Issued, isNew: Boolean): Outcome {
        var failures = 0
        var worked = !isNew
        if (isNew) delay(POLL_MS)
        while (true) {
            val outcome = when (code) {
                is Issued.ByService -> ask(code)
                is Issued.ByServer -> ask(code)
            }
            outcome.onSuccess {
                failures = 0
                when (it) {
                    null -> worked = true
                    // One that never worked: asking for the next right away would go on forever.
                    Outcome.Expired -> return if (worked) it else Outcome.Lost
                    else -> return it
                }
            }.onFailure {
                if (it !is StunClientError.Network && code is Issued.ByService) return Outcome.Lost
                if (++failures >= MAX_POLL_FAILURES) return Outcome.Lost
            }
            delay(POLL_MS)
        }
    }

    /** Null while the owner hasn't entered the code yet. */
    private suspend fun ask(code: Issued.ByService): Result<Outcome?> = try {
        val answer = code.service.activationStatus(code.activation.activationId, code.activation.pollToken)
        val deviceId = answer.deviceId
        val swarm = answer.swarm
        when (answer.status) {
            ActivationStatus.PENDING -> Result.success(null)
            ActivationStatus.EXPIRED -> Result.success(Outcome.Expired)
            ActivationStatus.APPROVED -> if (deviceId == null || swarm == null) {
                Result.success(Outcome.Lost)
            } else {
                Result.success(
                    Outcome.Approved(
                        ServerApproval.ThroughService(
                            code.acceptedAs ?: code.activation.accessToken,
                            deviceId,
                            swarm,
                            keepsOthers = code.acceptedAs != null,
                        ),
                    ),
                )
            }
        }
    } catch (error: StunClientError) {
        Result.failure(error)
    }

    private suspend fun ask(code: Issued.ByServer): Result<Outcome?> =
        pairing.pollPairing(code.server, code.activation).map { status ->
            when (status) {
                "pending" -> null
                "approved" -> Outcome.Approved(ServerApproval.AtHome(code.server))
                "expired" -> Outcome.Expired
                else -> Outcome.Lost
            }
        }
}
