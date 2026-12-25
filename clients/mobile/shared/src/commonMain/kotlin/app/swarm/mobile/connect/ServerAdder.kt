/**
 * Adding a server: this device shows a code, its owner types that code into
 * SWARM Server, and the device is let in. The same steps and wire protocols
 * as the Fire TV app, over the home network or the SWARM service, plus the
 * public demo server, which needs no code.
 */
package app.swarm.mobile.connect

import app.swarm.mobile.NoticeKind
import app.swarm.mobile.Notices
import app.swarm.mobile.data.Membership
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.platform.SwarmService
import app.swarm.tv.app.data.DEMO_CONNECTION_FAILED
import app.swarm.tv.app.data.DEMO_SERVER_NAME
import app.swarm.tv.app.data.DEMO_UNAVAILABLE
import app.swarm.tv.app.data.LanServer
import app.swarm.tv.app.data.RosterServer
import app.swarm.tv.app.data.awaitDemoConnection
import app.swarm.tv.app.data.demoJoinError
import app.swarm.tv.app.data.parseManualServerInput
import app.swarm.tv.app.data.selectDemoServer
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.client.StunClientError
import app.swarm.tv.core.rest.ActivationStatus
import app.swarm.tv.core.rest.DeviceRegistration
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmSummary
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** What is being added, kept so "Try again" can repeat it. */
sealed interface AddRequest {
    /** Any server, through the SWARM service: works at home and away. */
    data object Swarm : AddRequest

    /** One found on this network. */
    data class Home(val server: LanServer) : AddRequest

    /** One whose address was typed in, for networks that hide it from discovery. */
    data class Address(val text: String) : AddRequest
    data object Demo : AddRequest
}

sealed interface AddState {
    val request: AddRequest

    data class Working(override val request: AddRequest, val message: String) : AddState
    data class ShowingCode(override val request: AddRequest, val code: String, val serverName: String?) : AddState
    data class Failed(override val request: AddRequest, val message: String) : AddState
}

private const val POLL_MS = 2_000L

/** The device can lose its network, or be put away, while its owner walks to the computer. */
private const val MAX_POLL_FAILURES = 15
private const val ALREADY_APPROVED_CHECK_MS = 4_000L
private const val NO_SERVICE = "This app build does not have a SWARM service configured."

class ServerAdder(
    private val platform: Platform,
    private val saved: SavedState,
    private val notices: Notices,
    private val scope: CoroutineScope,
    /** A server just let this device in. Its library is passed along if it was loaded on the way. */
    private val onAdded: (List<MergedEntry>?) -> Unit,
) {
    private var job: Job? = null
    private val current = MutableStateFlow<AddState?>(null)
    val state: StateFlow<AddState?> = current.asStateFlow()

    private val demoIsUp = MutableStateFlow(false)

    /**
     * Whether to offer the demo server: it is up, and joining it wouldn't
     * cost the viewer anything. Joining gives this device a new identity on
     * the service, which would drop the servers approved for the one it has.
     */
    val demoAvailable: StateFlow<Boolean> = combine(demoIsUp, saved.membership.flow) { up, membership ->
        up && membership?.swarms.isNullOrEmpty()
    }.stateIn(scope, SharingStarted.Eagerly, false)

    val deviceName: String get() = saved.deviceName.value.ifBlank { platform.device.defaultName }

    suspend fun checkDemo() {
        demoIsUp.value = try {
            platform.service?.demoAvailable() == true
        } catch (error: StunClientError) {
            false
        }
    }

    fun start(request: AddRequest) {
        job?.cancel()
        val message = if (request == AddRequest.Demo) "Connecting to the demo server…" else "Getting a code…"
        current.value = AddState.Working(request, message)
        job = scope.launch {
            try {
                when (request) {
                    AddRequest.Swarm -> addThroughService()
                    is AddRequest.Home -> addAtHome(request, request.server)
                    is AddRequest.Address -> addByAddress(request)
                    AddRequest.Demo -> addDemo()
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: StunClientError) {
                platform.log("could not add a server", error)
                fail(request, if (error is StunClientError.Network) SERVICE_UNREACHABLE else error.message.orEmpty())
            }
        }
    }

    fun retry() {
        current.value?.let { start(it.request) }
    }

    fun cancel() {
        job?.cancel()
        job = null
        current.value = null
    }

    private fun fail(request: AddRequest, message: String) {
        current.value = AddState.Failed(request, message)
    }

    private fun finish(name: String, library: List<MergedEntry>? = null) {
        current.value = null
        notices.show("$name was added.", NoticeKind.SUCCESS)
        onAdded(library)
    }

    private fun registration() = DeviceRegistration(
        name = deviceName,
        deviceType = DeviceType.CLIENT,
        machineId = platform.device.machineId,
        certFingerprint = platform.device.certFingerprint,
        platform = platform.device.platform,
        appVersion = platform.device.appVersion,
    )

    private suspend fun addThroughService() {
        val request = AddRequest.Swarm
        val service = platform.service ?: return fail(request, NO_SERVICE)
        var existing = saved.membership.value?.let { platform.tokens.load() }
        val activation = try {
            service.createActivation(registration(), existing)
        } catch (error: StunClientError) {
            if (existing == null || !error.isUnauthorized) throw error
            // A demo membership, or one the service no longer knows, can't take a private server.
            existing = null
            service.createActivation(registration(), null)
        }
        current.value = AddState.ShowingCode(request, activation.code, serverName = null)
        var failures = 0
        while (true) {
            delay(POLL_MS)
            val answer = try {
                service.activationStatus(activation.activationId, activation.pollToken).also { failures = 0 }
            } catch (error: StunClientError.Network) {
                if (++failures >= MAX_POLL_FAILURES) throw error
                continue
            }
            when (answer.status) {
                ActivationStatus.PENDING -> Unit
                ActivationStatus.EXPIRED -> return fail(request, CODE_EXPIRED)
                ActivationStatus.APPROVED -> {
                    val deviceId = answer.deviceId ?: throw StunClientError.Decode("approved activation had no device")
                    val swarm = answer.swarm ?: throw StunClientError.Decode("approved activation had no swarm")
                    val token = existing ?: activation.accessToken
                    withContext(NonCancellable) {
                        saveMembership(token, deviceId, swarm, keepOthers = existing != null)
                        welcome(serversOf(service, token, swarm.id), swarm.id)
                    }
                    return finish(swarm.name)
                }
            }
        }
    }

    private suspend fun saveMembership(token: String, deviceId: String, swarm: SwarmSummary, keepOthers: Boolean) {
        val others = saved.membership.value?.swarms.orEmpty().filter { keepOthers && it.id != swarm.id }
        if (!keepOthers) {
            platform.tokens.save(token)
            // Those servers were approved for the identity this one replaces.
            saved.roster.value = emptyList()
        }
        saved.membership.value = Membership(deviceId, others + swarm)
    }

    /** Approval already happened, so failing to list the server now is no reason to fail: the next load finds it. */
    private suspend fun serversOf(service: SwarmService, token: String, swarmId: String): List<SwarmDevice> = try {
        service.serversOf(token, swarmId)
    } catch (error: StunClientError) {
        platform.log("could not read the added server's details", error)
        emptyList()
    }

    /** A server added again after being removed is back, even where an older list named it all along. */
    private fun welcome(servers: List<SwarmDevice>, swarmId: String) {
        val added = servers.filter { it.deviceType != DeviceType.CLIENT }.map { RosterServer(it, setOf(swarmId)) }
        val fingerprints = added.mapTo(hashSetOf()) { it.fingerprint }
        saved.roster.value = saved.roster.value.filterNot { it.fingerprint in fingerprints } + added
        saved.hiddenServers.value -= fingerprints
        saved.revokedServers.value = saved.revokedServers.value.filterNot { it.fingerprint in fingerprints }
    }

    private suspend fun addByAddress(request: AddRequest.Address) {
        val (host, port) = parseManualServerInput(request.text)
            ?: return fail(request, "Enter the server's IP address, optionally with :port (for example 192.168.0.126).")
        val server = platform.pairing.fetchServerInfo(host, port).getOrElse {
            return fail(request, it.message ?: "Could not reach that address.")
        }
        addAtHome(request, server)
    }

    private suspend fun addAtHome(request: AddRequest, server: LanServer) {
        // It may still trust this device, for instance after being removed here only.
        val device = server.asSwarmDevice()
        val alreadyApproved = withTimeoutOrNull(ALREADY_APPROVED_CHECK_MS) { platform.servers.canReach(device) } == true
        if (!alreadyApproved) {
            // Forget that it said no a moment ago.
            platform.servers.forget(device.deviceId)
            val activation = platform.pairing.beginPairing(server, deviceName, platform.device.certFingerprint)
                .getOrElse { return fail(request, it.message ?: "Could not get a code from ${server.name}.") }
            current.value = AddState.ShowingCode(request, activation.code, server.name)
            var failures = 0
            while (true) {
                delay(POLL_MS)
                val status = platform.pairing.pollPairing(server, activation).getOrElse {
                    if (++failures >= MAX_POLL_FAILURES) {
                        return fail(request, it.message ?: "${server.name} stopped answering.")
                    }
                    null
                } ?: continue
                failures = 0
                when (status) {
                    "pending" -> Unit
                    "approved" -> break
                    "expired" -> return fail(request, CODE_EXPIRED)
                    else -> return fail(request, "${server.name} gave an answer this app doesn't understand.")
                }
            }
        }
        saved.homeServers.value = saved.homeServers.value.filterNot { it.fingerprint == server.fingerprint } + server
        saved.hiddenServers.value -= server.fingerprint
        saved.revokedServers.value = saved.revokedServers.value.filterNot { it.fingerprint == server.fingerprint }
        finish(server.name)
    }

    private suspend fun addDemo() {
        val request = AddRequest.Demo
        val service = platform.service ?: return fail(request, NO_SERVICE)
        val joined = try {
            service.joinDemo(registration())
        } catch (error: StunClientError) {
            return fail(request, demoJoinError(error))
        }
        var peer: SwarmDevice? = null
        var added = false
        try {
            val link = scope.launch { platform.servers.linkToService(joined.accessToken, joined.deviceId) }
            var listed = false
            val connected = try {
                awaitDemoConnection {
                    val roster = try {
                        service.serversOf(joined.accessToken, joined.swarm.id)
                    } catch (_: StunClientError) {
                        return@awaitDemoConnection null
                    }
                    val server = selectDemoServer(roster, joined.deviceId)?.copy(name = DEMO_SERVER_NAME, online = true)
                        ?: return@awaitDemoConnection null
                    listed = true
                    peer = server
                    val library = platform.servers.loadLibrary(listOf(server)) {}
                    library.takeIf { it.unreachable.isEmpty() }?.let { server to it.entries }
                }
            } finally {
                link.cancel()
            }
            if (connected == null) return fail(request, if (listed) DEMO_CONNECTION_FAILED else DEMO_UNAVAILABLE)
            val (server, library) = connected
            withContext(NonCancellable) {
                val swarm = joined.swarm.copy(name = DEMO_SERVER_NAME)
                saveMembership(joined.accessToken, joined.deviceId, swarm, keepOthers = false)
                welcome(listOf(server), swarm.id)
                added = true
            }
            finish(DEMO_SERVER_NAME, library)
        } finally {
            if (!added) {
                withContext(NonCancellable) {
                    platform.servers.unlinkFromService()
                    peer?.let { platform.servers.forget(it.deviceId) }
                }
            }
        }
    }

    private companion object {
        const val CODE_EXPIRED = "This code expired. Try again to get a new one."
        const val SERVICE_UNREACHABLE =
            "Can't reach the SWARM service. If the server is on this network, choose it from the list or enter its IP address."
    }
}
