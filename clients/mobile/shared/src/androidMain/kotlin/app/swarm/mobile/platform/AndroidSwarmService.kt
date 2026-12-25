package app.swarm.mobile.platform

import app.swarm.tv.core.client.StunApiClient
import app.swarm.tv.core.rest.ActivationStatusResponse
import app.swarm.tv.core.rest.CreateActivationResponse
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.RegisterDeviceResponse
import app.swarm.tv.core.rest.SwarmDevice

class AndroidSwarmService(url: String) : SwarmService {
    private val api = StunApiClient(url)

    /** Shorter limits, because it is asked on the first screen. */
    private val demo = StunApiClient.forDemo(url)

    override suspend fun createActivation(device: DeviceRegistration, accessToken: String?): CreateActivationResponse =
        api.createActivation(device, accessToken)

    override suspend fun activationStatus(activationId: String, pollToken: String): ActivationStatusResponse =
        api.activationStatus(activationId, pollToken)

    override suspend fun demoAvailable(): Boolean = demo.demoAvailability().available

    override suspend fun joinDemo(device: DeviceRegistration): RegisterDeviceResponse = demo.joinDemo(device)

    override suspend fun serversOf(accessToken: String, swarmId: String): List<SwarmDevice> =
        api.swarmDevices(accessToken, swarmId).devices

    override suspend fun leave(accessToken: String, swarmId: String, deviceId: String) =
        api.leaveSwarm(accessToken, swarmId, deviceId)
}
