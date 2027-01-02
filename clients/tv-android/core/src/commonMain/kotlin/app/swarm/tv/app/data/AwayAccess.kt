/**
 * Makes a server that approved this device at home work away from home too,
 * by itself. Such a server was approved with its own code because the SWARM
 * service was out of reach, so the service can't connect the two later. Once
 * both reach it, this device gets a code from the service and hands it to the
 * server over the connection they already trust, and the server approves it.
 */
package app.swarm.tv.app.data

import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.ActivationStatus
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.coroutines.delay

/** The part of the SWARM service this needs. All throw [StunClientError] on failure. */
interface ServerListService : CodeService {
    suspend fun serversOf(accessToken: String, swarmId: String): List<SwarmDevice>
    suspend fun leave(accessToken: String, swarmId: String, deviceId: String)
}

/** What the app around [AwayAccess] knows and does. */
interface AwayAccessHost {
    val service: ServerListService?
    fun registration(): DeviceRegistration

    /** This device's sign-in at [service], if it has one. */
    suspend fun accessToken(): String?

    /** The lists this device is on at the service, one for each server approved there. */
    fun joinedLists(): Set<String>

    /** Servers approved at home only, and connected right now. */
    fun homeOnlyServers(): List<SwarmDevice>

    /** Whether the server with this certificate is still one this device uses at home. */
    fun isHomeServer(fingerprint: String): Boolean

    /** Nothing is playing or about to, so the server list can change unnoticed. */
    fun isQuiet(): Boolean

    /** The status a server gave for [path], or null if it didn't answer. */
    suspend fun ask(server: SwarmDevice, path: String): Int?

    /** Fetches the library of [server], as the service lists it, so that [adopt] has it at hand. */
    suspend fun preload(server: SwarmDevice)

    /** Saves the approval and goes on with [server] in place of the one known from home. Called while quiet. */
    suspend fun adopt(approval: ServerApproval.ThroughService, server: SwarmDevice)
}

private const val PATH = "/activation/remote"
private const val READY = 204
private const val CHECK_MS = 10_000L
private const val QUIET_CHECK_MS = 1_000L
private const val ANSWER_TRIES = 3
private const val ANSWER_RETRY_MS = 2_000L

/**
 * The service gives one home 20 codes an hour, for adding servers as well. These
 * waits use four in the first hour for a server that keeps failing, then fewer.
 */
private const val FIRST_WAIT_MS = 2 * 60_000L
private const val WAIT_GROWTH = 3
private const val LONGEST_WAIT_MS = 6 * 60 * 60_000L

class AwayAccess(private val host: AwayAccessHost) {
    private class Wait(val untilMs: Long, val lengthMs: Long)

    private val waits = mutableMapOf<String, Wait>()
    private var elapsedMs = 0L

    /** Looks for servers to upgrade for as long as the app runs, one at a time. */
    suspend fun keepUpgrading() {
        while (true) {
            delay(CHECK_MS)
            elapsedMs += CHECK_MS
            for (server in host.homeOnlyServers()) {
                if (!host.isQuiet()) break
                val key = normalizeFingerprint(server.certFingerprint)
                val last = waits[key]
                if (last != null && elapsedMs < last.untilMs) continue
                // Even after a success, so that one that doesn't last can't repeat without end.
                val wait = last?.let { (it.lengthMs * WAIT_GROWTH).coerceAtMost(LONGEST_WAIT_MS) } ?: FIRST_WAIT_MS
                waits[key] = Wait(elapsedMs + wait, wait)
                try {
                    upgrade(server, key)
                } catch (_: StunClientError) {
                    // The service is out of reach or has no code to give. Later, then.
                }
            }
        }
    }

    private suspend fun upgrade(home: SwarmDevice, fingerprint: String) {
        val service = host.service ?: return
        // Costs no code. An older server doesn't know the question, and one
        // without remote access says so.
        if (host.ask(home, PATH) != READY) return

        val signIn = host.accessToken()
        val (code, keptSignIn) = newCode(service, signIn) ?: return
        host.ask(home, "$PATH/${code.code}")
        // Whatever became of the server's answer, the service knows.
        val answer = patiently { service.activationStatus(code.activationId, code.pollToken) }
        val approved = approval(answer, code, keptSignIn) ?: return

        val listed = patiently { service.serversOf(approved.accessToken, approved.swarm.id) }
            .filter(SwarmDevice::isMediaServer)
            .firstOrNull { normalizeFingerprint(it.certFingerprint) == fingerprint }
        if (listed != null) host.preload(listed)
        while (!host.isQuiet()) delay(QUIET_CHECK_MS)
        // The service has to name the certificate this device pinned at home. And
        // the viewer may have removed the server meanwhile.
        if (listed == null || !host.isHomeServer(fingerprint)) {
            if (approved.swarm.id !in host.joinedLists()) {
                service.leave(approved.accessToken, approved.swarm.id, approved.deviceId)
            }
            return
        }
        // Signed in another way meanwhile: saving this would undo that.
        if (host.accessToken() != signIn) return
        host.adopt(approved, listed)
    }

    /**
     * A code, and the sign-in the approval will be added to, if any. A new
     * sign-in replaces the old one and every server approved for it, so it is
     * only asked for when there are none. The public demo counts as one.
     */
    private suspend fun newCode(service: CodeService, signIn: String?): Pair<CreateActivationResponse, String?>? {
        val replaceable = host.joinedLists().isEmpty()
        if (signIn == null && !replaceable) return null
        return try {
            service.createActivation(host.registration(), signIn) to signIn
        } catch (error: StunClientError) {
            if (signIn == null || !error.isUnauthorized || !replaceable) throw error
            service.createActivation(host.registration(), null) to null
        }
    }

    private fun approval(
        answer: ActivationStatusResponse,
        code: CreateActivationResponse,
        keptSignIn: String?,
    ): ServerApproval.ThroughService? {
        if (answer.status != ActivationStatus.APPROVED) return null
        return ServerApproval.ThroughService(
            accessToken = keptSignIn ?: code.accessToken,
            deviceId = answer.deviceId ?: return null,
            swarm = answer.swarm ?: return null,
            keepsOthers = keptSignIn != null,
        )
    }

    /** An approval already given is worth a few tries. */
    private suspend fun <T> patiently(ask: suspend () -> T): T {
        repeat(ANSWER_TRIES - 1) {
            try {
                return ask()
            } catch (_: StunClientError.Network) {
                delay(ANSWER_RETRY_MS)
            }
        }
        return ask()
    }
}
