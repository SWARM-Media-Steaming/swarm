package app.swarm.tv.core.client

sealed class StunClientError(message: String) : Exception(message) {
    class Network(message: String) : StunClientError(message)
    class Api(val status: Int, val code: String, val apiMessage: String) : StunClientError(apiMessage)
    class Decode(message: String) : StunClientError(message)

    /** The caller's cue to drop the stored token and prompt for a fresh join code. */
    val isUnauthorized: Boolean get() = this is Api && status == 401
}
