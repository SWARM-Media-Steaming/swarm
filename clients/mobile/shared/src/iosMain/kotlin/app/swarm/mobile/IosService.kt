package app.swarm.mobile

import app.swarm.mobile.platform.SwarmService
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.*
import kotlinx.coroutines.CancellationException
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString

internal class IosService(private val native: IosNative) : SwarmService {
    private fun segment(value: String): String {
        if (!value.matches(Regex("[A-Za-z0-9_-]{1,128}"))) throw StunClientError.Decode("Invalid server details.")
        return value
    }

    private suspend fun fetch(
        path: String,
        token: String? = null,
        body: String? = null,
        method: String = if (body == null) "GET" else "POST",
    ): String {
        val limit = if (path.startsWith("/demo")) 8_000L else 15_000L
        val reply = try {
            call(limit) { native.rest(method, "/api/v1$path", token, body, it) }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            throw StunClientError.Network("Can't reach the SWARM service.")
        }
        if (reply.status !in 200..299) {
            val code = runCatching { SwarmJson.decodeFromString<ApiError>(reply.body).code }.getOrNull()
            throw StunClientError.Api(reply.status, code.orEmpty(), "The SWARM service refused the request. Try again.")
        }
        return reply.body
    }

    private inline fun <reified T> decode(body: String): T =
        runCatching { SwarmJson.decodeFromString<T>(body) }.getOrElse {
            throw StunClientError.Decode("The SWARM service gave an unexpected answer. Try again.")
        }

    override suspend fun createActivation(device: DeviceRegistration, accessToken: String?): CreateActivationResponse {
        val answer = decode<CreateActivationResponse>(
            fetch("/activations", accessToken, SwarmJson.encodeToString(CreateActivationRequest(device))),
        )
        if (!answer.code.matches(Regex("[0-9]{8}"))) throw StunClientError.Decode("Couldn't get a code. Try again.")
        return answer
    }

    override suspend fun activationStatus(activationId: String, pollToken: String): ActivationStatusResponse =
        decode(fetch("/activations/${segment(activationId)}", pollToken))

    override suspend fun demoAvailable() = decode<DemoAvailabilityResponse>(fetch("/demo")).available

    override suspend fun joinDemo(device: DeviceRegistration): RegisterDeviceResponse =
        decode(fetch("/demo/join", body = SwarmJson.encodeToString(DemoJoinRequest(device))))

    override suspend fun serversOf(accessToken: String, swarmId: String): List<SwarmDevice> =
        decode<SwarmDevicesResponse>(fetch("/swarms/${segment(swarmId)}/devices", accessToken)).devices

    override suspend fun leave(accessToken: String, swarmId: String, deviceId: String) {
        fetch("/swarms/${segment(swarmId)}/devices/${segment(deviceId)}", accessToken, method = "DELETE")
    }
}
