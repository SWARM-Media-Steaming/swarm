/**
 * Ties every hole-punch primitive together into one "connect to this peer"
 * flow, mirroring `crates/swarm-connect/src/lib.rs`'s
 * `initiate_punch_connection` (Rust) — but only the "I" (initiator) role.
 * The Fire TV client only ever dials out to servers, never accepts an
 * inbound connection, so it doesn't need the "R" (responder) role Rust's
 * `ServerCore` has — a smaller, more scoped port than the Rust side needed.
 */
package app.swarm.tv.core.transport

import app.swarm.tv.core.client.SignalingClient
import app.swarm.tv.core.signal.Candidate
import app.swarm.tv.core.signal.CandidateKind
import app.swarm.tv.core.signal.SignalMessage
import app.swarm.tv.core.signal.SignalPayload
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.security.PrivateKey
import java.security.cert.X509Certificate
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

private const val ANSWER_TIMEOUT_MS = 10_000L
private const val CONFIRMATION_TIMEOUT_MS = 10_000L

sealed class PunchConnectError(message: String) : Exception(message) {
    data object AnswerTimeout : PunchConnectError("timed out waiting for the peer's answer")
    data object ConfirmationTimeout : PunchConnectError("timed out waiting for mutual punch confirmation")
    data object SignalingClosed : PunchConnectError("signaling connection closed mid-attempt")
    class PeerError(val code: String, val serverMessage: String) :
        PunchConnectError("peer reported a signaling error ($code): $serverMessage")
    class FingerprintMismatch(val expected: String, val actual: String) : PunchConnectError(
        "peer's answer certificate fingerprint didn't match the pinned roster entry (expected $expected, got $actual)",
    )
    data object NoCandidates : PunchConnectError("no usable candidates to punch toward")
}

/** What a punch attempt learns on the way, for explaining one that fails. */
enum class PunchStep { REFLECTOR_ANSWERED, REFLECTOR_SILENT, OFFER_ANSWERED }

/**
 * The "I" (initiator) role: offers, waits for an answer pinned to
 * [expectedFingerprint], punches to the answered candidates, confirms
 * mutually, and dials QUIC over the punched socket via
 * [PeerQuicClient.connect]'s `localSocketPort` (see its doc comment for
 * why that — not a literal socket handoff — is what kwik allows).
 *
 * When the answer carries a `forwarded` candidate (a port open on the
 * server's router), that one is dialed directly at the same time, and the
 * first to connect is used. Not one after the other: the server only punches
 * for about four seconds, so waiting for a dead port to time out would cost
 * the punch its chance.
 */
suspend fun initiatePunchConnection(
    signaling: SignalingClient,
    signalRx: ReceiveChannel<SignalMessage>,
    reflectorAddr: InetSocketAddress,
    peerDeviceId: String,
    ownFingerprint: String,
    clientCertificate: X509Certificate,
    clientKey: PrivateKey,
    expectedFingerprint: String,
    onStep: (PunchStep) -> Unit = {},
): PeerQuicClient {
    val socket = DatagramSocket(0)
    val punchId = randomPunchId()
    try {
        val candidates = gatherCandidates(socket, reflectorAddr)
        val reflected = candidates.any { it.kind == CandidateKind.REFLEXIVE }
        onStep(if (reflected) PunchStep.REFLECTOR_ANSWERED else PunchStep.REFLECTOR_SILENT)
        signaling.sendSignal(peerDeviceId, SignalPayload.Offer(punchId, candidates, ownFingerprint))

        val answer = awaitSignalPayload(signalRx, peerDeviceId, ANSWER_TIMEOUT_MS, PunchConnectError.AnswerTimeout) { payload ->
            (payload as? SignalPayload.Answer)?.takeIf { it.punchId == punchId }
        }
        onStep(PunchStep.OFFER_ANSWERED)
        if (answer.certFingerprint != expectedFingerprint) {
            throw PunchConnectError.FingerprintMismatch(expectedFingerprint, answer.certFingerprint)
        }

        val (forwarded, punchable) = answer.candidates.partition { it.kind == CandidateKind.FORWARDED }
        val punched: suspend () -> PeerQuicClient = {
            val targets = candidateAddrs(punchable)
            if (targets.isEmpty()) throw PunchConnectError.NoCandidates
            val confirmedAddr = punch(socket, targets)
            signaling.sendSignal(peerDeviceId, SignalPayload.Punched(punchId, true))

            awaitSignalPayload(signalRx, peerDeviceId, CONFIRMATION_TIMEOUT_MS, PunchConnectError.ConfirmationTimeout) { payload ->
                (payload as? SignalPayload.Punched)?.takeIf { it.punchId == punchId && it.ok }
            }

            val heldPort = socket.localPort
            socket.close()
            dial(confirmedAddr, clientCertificate, clientKey, expectedFingerprint, localSocketPort = heldPort)
        }
        val openPort = candidateAddrs(forwarded).firstOrNull { !it.isUnresolved } ?: return punched()
        return firstToConnect(
            punched,
            { dial(openPort, clientCertificate, clientKey, expectedFingerprint) },
        )
    } finally {
        socket.close() // also ends a punch still under way
    }
}

/** Blocks, so nothing suspends between connecting and handing the connection over. */
private fun dial(
    address: InetSocketAddress,
    clientCertificate: X509Certificate,
    clientKey: PrivateKey,
    expectedFingerprint: String,
    localSocketPort: Int? = null,
): PeerQuicClient = PeerQuicClient.connect(
    address.address.hostAddress,
    address.port,
    clientCertificate,
    clientKey,
    expectedFingerprint,
    localSocketPort = localSocketPort,
)

/**
 * Runs every attempt at once and returns the first connection. The others are
 * cancelled, and closed should they still connect. When all fail, throws what
 * the first attempt in the list failed with.
 */
@OptIn(ExperimentalCoroutinesApi::class)
internal suspend fun <T : AutoCloseable> firstToConnect(vararg attempts: suspend () -> T): T {
    val winner = CompletableDeferred<T>()
    // Not children of the caller: a blocking dial cannot be interrupted, and
    // the winner must not wait for it.
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    val errors = arrayOfNulls<Throwable>(attempts.size)
    val running = attempts.mapIndexed { index, attempt ->
        scope.launch {
            val connection = runCatching { attempt() }.getOrElse { error ->
                errors[index] = error
                return@launch
            }
            if (!winner.complete(connection)) runCatching { connection.close() }
        }
    }
    scope.launch {
        running.joinAll()
        winner.completeExceptionally(errors.firstNotNullOfOrNull { it } ?: PunchConnectError.NoCandidates)
    }
    var handedOver = false
    try {
        return winner.await().also { handedOver = true }
    } finally {
        scope.cancel()
        if (!handedOver) {
            // The caller gave up: nobody owns a connection made in the meantime
            // or later.
            winner.cancel()
            runCatching { winner.getCompleted().close() }
        }
    }
}

private fun randomPunchId(): String {
    val bytes = ByteArray(16)
    Random.nextBytes(bytes)
    return bytes.joinToString("") { "%02x".format(it) }
}

private suspend fun gatherCandidates(socket: DatagramSocket, reflectorAddr: InetSocketAddress): List<Candidate> {
    val candidates = mutableListOf<Candidate>()
    val local = detectLocalIpv4()
    candidates += Candidate(CandidateKind.LAN, local.hostAddress, socket.localPort)
    runCatching { reflexiveAddr(socket, reflectorAddr) }.getOrNull()?.let { reflexive ->
        candidates += Candidate(CandidateKind.REFLEXIVE, reflexive.address.hostAddress, reflexive.port)
    }
    return candidates
}

/** LAN candidates first, matching the protocol doc's punch ordering. */
private fun candidateAddrs(candidates: List<Candidate>): List<InetSocketAddress> {
    val order = mapOf(CandidateKind.LAN to 0, CandidateKind.FORWARDED to 1, CandidateKind.REFLEXIVE to 2)
    return candidates.sortedBy { order.getValue(it.kind) }.mapNotNull { candidate ->
        runCatching { InetSocketAddress(candidate.ip, candidate.port) }.getOrNull()
    }
}

/**
 * Waits for a `Signal` from [fromDevice] whose payload [matches] accepts,
 * ignoring anything else (presence, signals from other peers, non-matching
 * payloads) that arrives in the meantime — this attempt only cares about
 * its own negotiation. An `Error` frame is treated as fatal immediately.
 */
private suspend fun <T> awaitSignalPayload(
    rx: ReceiveChannel<SignalMessage>,
    fromDevice: String,
    timeoutMs: Long,
    onTimeout: PunchConnectError,
    matches: (SignalPayload) -> T?,
): T = withTimeoutOrNull(timeoutMs) {
    while (true) {
        val message = rx.receiveCatching().getOrNull() ?: throw PunchConnectError.SignalingClosed
        when (message) {
            is SignalMessage.Signal -> if (message.from == fromDevice) {
                matches(message.payload)?.let { return@withTimeoutOrNull it }
            }
            is SignalMessage.Error -> throw PunchConnectError.PeerError(message.code, message.message)
            else -> {}
        }
    }
    error("unreachable: the loop above only exits via return or throw")
} ?: throw onTimeout
