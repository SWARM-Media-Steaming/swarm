package app.swarm.mobile

import app.swarm.tv.core.connect.ConnectionAttempt
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.connectionFailureMessage
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.*
import kotlin.coroutines.resume

/** Swift owns the C callbacks and copies their buffers before returning to Rust.
 * Only the terminal reply completes a request. Signaling events are separate. */
interface IosCancellation {
    fun cancel()
}

class IosReply internal constructor(
    private val complete: (String, String) -> Unit,
    private val onEvent: (String) -> Unit,
) {
    fun finish(json: String, body: String) = complete(json, body)
    fun event(json: String) = onEvent(json)
}

interface IosNative {
    fun request(operation: String, argument: String, json: String, reply: IosReply): IosCancellation
    fun rest(method: String, path: String, token: String?, body: String?, reply: IosReply): IosCancellation
    fun proxy(server: String, path: String): String?
    fun disconnect(server: String)
    fun read(key: String): String?
    fun write(key: String, value: String?)
    fun token(): String?
    fun saveToken(value: String?): Boolean
    fun browse(discovery: IosDiscovery?)
    fun licenses()
}

internal data class Reply(val result: JsonObject, val body: String) {
    val status: Int get() = result["status"]?.jsonPrimitive?.intOrNull ?: 0
}

internal class ConnectionError(val code: String) : Exception("Connection failed")

internal fun failureOf(code: String): ConnectionFailure = when (code) {
    "offline" -> ConnectionFailure.DEVICE_OFFLINE
    "service_unreachable" -> ConnectionFailure.SERVICE_DOWN
    "udp_blocked", "network_blocked" -> ConnectionFailure.NETWORK_BLOCKED
    "identity_mismatch", "not_authorized" -> ConnectionFailure.NOT_APPROVED
    "server_offline" -> ConnectionFailure.SERVER_OFF
    "no_answer", "cancelled", "internal" -> ConnectionFailure.NO_ANSWER
    else -> ConnectionFailure.NO_ANSWER
}

internal fun attemptFor(code: String) = when (failureOf(code)) {
    ConnectionFailure.DEVICE_OFFLINE -> ConnectionAttempt(deviceOffline = true)
    ConnectionFailure.SERVICE_DOWN -> ConnectionAttempt(signalingAvailable = false)
    ConnectionFailure.NOT_APPROVED -> ConnectionAttempt(refusedByServer = true)
    ConnectionFailure.NETWORK_BLOCKED -> ConnectionAttempt(offerAnswered = true, reflectorAnswered = code != "udp_blocked")
    ConnectionFailure.SERVER_OFF -> ConnectionAttempt(listedOffline = true)
    // Whether that means offline depends on what the service lists, which the classifier knows.
    ConnectionFailure.NO_ANSWER -> ConnectionAttempt(offerAnswered = false)
}

internal fun messageFor(code: String, name: String): String = when (code) {
    "identity_mismatch" -> "The certificate for $name changed. Check the server before adding it again."
    "cancelled" -> "The connection was cancelled. Try again."
    "internal" -> "Couldn't connect to $name. Try again."
    else -> connectionFailureMessage(failureOf(code), name)
}

internal suspend fun call(
    timeout: Long,
    onEvent: (String) -> Unit = {},
    start: (IosReply) -> IosCancellation,
): Reply {
    val (json, body) = withTimeoutOrNull(timeout) {
        suspendCancellableCoroutine<Pair<String, String>> { continuation ->
            val handle = start(IosReply({ json, body -> continuation.resume(json to body) }, onEvent))
            continuation.invokeOnCancellation { handle.cancel() }
        }
    } ?: throw ConnectionError("no_answer")
    val envelope = runCatching { Json.parseToJsonElement(json).jsonObject }.getOrNull()
        ?: throw ConnectionError("internal")
    val error = envelope["error"]?.jsonObject?.get("code")?.jsonPrimitive?.content
    if (error != null) throw ConnectionError(error)
    return Reply(envelope["result"]?.jsonObject ?: throw ConnectionError("internal"), body)
}

internal suspend fun IosNative.ask(
    operation: String,
    argument: String = "",
    json: String = "{}",
    timeout: Long = 30_000,
): Reply = call(timeout) { request(operation, argument, json, it) }
