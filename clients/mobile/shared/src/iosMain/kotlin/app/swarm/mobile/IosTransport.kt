package app.swarm.mobile

import app.swarm.mobile.connect.address
import app.swarm.mobile.connect.fingerprint
import app.swarm.mobile.connect.homeOnly
import app.swarm.mobile.platform.*
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.CatalogMerger
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.peer.*
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.rest.SwarmJson
import app.swarm.tv.core.security.sha256Hex
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*

internal class IosTransport(
    private val native: IosNative,
    private val serviceUrl: String?,
    private val capabilities: CapabilityProfile,
    private val scope: CoroutineScope,
) : ServerTransport {
    private val mayFail = MutableStateFlow(false)
    override val remoteMayFail = mayFail.asStateFlow()
    private val linking = Mutex()
    private var signaling: IosCancellation? = null
    private var linkedDevice: String? = null
    private var linkGeneration = 0L
    private val attempts = mutableMapOf<String, String>()
    private val connected = mutableMapOf<String, SwarmDevice>()
    private val locks = mutableMapOf<String, Mutex>()
    private val catalogs = mutableMapOf<String, CatalogManifest>()

    override suspend fun linkToService(accessToken: String, deviceId: String): ServiceLink = linking.withLock {
        val url = serviceUrl ?: return@withLock ServiceLink.UNREACHABLE
        if (linkedDevice == deviceId && signaling != null) return@withLock ServiceLink.CONNECTED
        unlinkFromService()
        val config = buildJsonObject {
            put("service_url", url)
            put("device_id", deviceId)
            put("token", accessToken)
            put("capabilities", SwarmJson.encodeToJsonElement(capabilities))
        }
        val ready = CompletableDeferred<ServiceLink>()
        linkedDevice = deviceId
        val generation = ++linkGeneration
        signaling = native.request("signal", "", config.toString(), IosReply({ json, _ ->
            if (linkGeneration == generation) {
                signaling = null
                linkedDevice = null
            }
            ready.complete(if ("not_authorized" in json) ServiceLink.REFUSED else ServiceLink.UNREACHABLE)
        }, { json ->
            val event = Json.parseToJsonElement(json).jsonObject["event"]?.jsonObject
            if (linkGeneration == generation && event?.get("state")?.jsonPrimitive?.content == "connected") {
                ready.complete(ServiceLink.CONNECTED)
                val ports = event["reflector_ports"]
                if (ports != null) scope.launch {
                    val check = buildJsonObject { put("service_url", url); put("reflector_ports", ports) }
                    val result = try {
                        native.ask("check", json = check.toString()).result
                    } catch (error: ConnectionError) {
                        null
                    }
                    if (generation == linkGeneration) {
                        mayFail.value = result?.get("status")?.jsonPrimitive?.content in setOf("symmetric_nat", "udp_blocked")
                    }
                }
            }
        }))
        withTimeoutOrNull(12_000) { ready.await() } ?: ServiceLink.UNREACHABLE
    }

    override fun unlinkFromService() {
        linkGeneration++
        signaling?.cancel()
        signaling = null
        linkedDevice = null
        mayFail.value = false
    }

    override fun lastAttempt(serverId: String) = attempts[serverId]?.let(::attemptFor)

    override fun failureMessage(server: SwarmDevice, failure: ConnectionFailure): String {
        val code = attempts[server.deviceId]
        // A cancelled or broken attempt has its own sentence, whichever way silence was judged.
        val ownSentence = code == "cancelled" || code == "internal"
        val silent = failure == ConnectionFailure.SERVER_OFF || failure == ConnectionFailure.NO_ANSWER
        return if (code != null && (failureOf(code) == failure || ownSentence && silent)) messageFor(code, server.name)
        else super.failureMessage(server, failure)
    }

    private suspend fun connect(server: SwarmDevice) {
        val id = server.deviceId
        locks.getOrPut(id) { Mutex() }.withLock {
            if (connected[id] == server) return
            val target = buildJsonObject {
                put("server_id", id)
                put("fingerprint", server.fingerprint)
                server.address?.let { put("lan_address", it) }
                put("allow_punch", !server.homeOnly && serviceUrl != null && !id.startsWith("lan-"))
            }
            try {
                native.ask("connect", json = target.toString(), timeout = 35_000)
                connected[id] = server
                attempts.remove(id)
            } catch (error: ConnectionError) {
                attempts[id] = error.code
                connected.remove(id)
                throw error
            }
        }
    }

    private suspend fun send(server: SwarmDevice, request: PeerRequest, timeout: Long = 30_000): Reply {
        connect(server)
        return try {
            native.ask("request", server.deviceId, SwarmJson.encodeToString(request), timeout)
        } catch (error: ConnectionError) {
            connected.remove(server.deviceId)
            attempts[server.deviceId] = error.code
            throw error
        }
    }

    private suspend fun <T> attempt(fallback: T, work: suspend () -> T): T = try {
        work()
    } catch (error: CancellationException) {
        throw error
    } catch (error: Exception) {
        fallback
    }

    override suspend fun canReach(server: SwarmDevice) = attempt(false) {
        connected.remove(server.deviceId)
        connect(server)
        true
    }

    override suspend fun ask(server: SwarmDevice, path: String): Int? =
        attempt(null) { send(server, PeerRequest(path)).status }

    // The path monitor already asked Rust to restore the live routes. Drop
    // only our memoized targets so newly discovered addresses take priority.
    override suspend fun dropConnections() {
        connected.clear()
    }

    override suspend fun preferDirect(serverId: String) {
        connected.remove(serverId)
    }

    override suspend fun forget(serverId: String) {
        native.disconnect(serverId)
        connected.remove(serverId)
        attempts.remove(serverId)
        catalogs.remove(serverId)
        native.write(cacheKey(serverId), null)
    }

    private fun cacheKey(id: String) = "catalog-" + sha256Hex(id.encodeToByteArray())

    private suspend fun cached(id: String): CatalogManifest? {
        catalogs[id]?.let { return it }
        val stored = withContext(Dispatchers.Default) {
            native.read(cacheKey(id))?.let { runCatching { SwarmJson.decodeFromString<CatalogManifest>(it) }.getOrNull() }
        }
        if (stored != null && id !in catalogs) catalogs[id] = stored
        return catalogs[id]
    }

    private suspend fun store(id: String, manifest: CatalogManifest) {
        catalogs[id] = manifest
        val data = withContext(Dispatchers.Default) { SwarmJson.encodeToString(manifest) }
        if (catalogs[id] === manifest) native.write(cacheKey(id), data)
    }

    private suspend fun merged(servers: List<SwarmDevice>): List<MergedEntry> {
        val subset = catalogs.filterKeys { id -> servers.any { it.deviceId == id } }
        return withContext(Dispatchers.Default) { CatalogMerger.merge(subset) }
    }

    override suspend fun storedLibrary(servers: List<SwarmDevice>): List<MergedEntry> {
        servers.forEach { cached(it.deviceId) }
        return merged(servers)
    }

    private suspend fun refresh(server: SwarmDevice) {
        val previous = cached(server.deviceId)
        val thumb = send(server, PeerRequest("/catalog/thumbprint"), 10_000)
        check(thumb.status == 200)
        val version = SwarmJson.decodeFromString<CatalogThumbprint>(thumb.body)
        if (version.thumbprint == previous?.thumbprint) return
        val reply = send(server, PeerRequest("/catalog/manifest"), 33_000)
        check(reply.status == 200)
        store(server.deviceId, withContext(Dispatchers.Default) { SwarmJson.decodeFromString(reply.body) })
    }

    override suspend fun loadLibrary(
        servers: List<SwarmDevice>,
        onProgress: suspend (LibraryLoad) -> Unit,
    ): LibraryLoad = coroutineScope {
        val pending = servers.toMutableSet()
        val unreachable = mutableListOf<SwarmDevice>()
        val progress = Mutex()
        servers.map { server ->
            async {
                val success = attempt(false) {
                    withTimeoutOrNull(45_000) { refresh(server); true } == true
                }
                progress.withLock {
                    pending.remove(server)
                    if (!success) {
                        if (server.deviceId !in attempts) attempts[server.deviceId] = "no_answer"
                        unreachable.add(server)
                    }
                    if (pending.isNotEmpty()) onProgress(LibraryLoad(merged(servers), unreachable.toList()))
                }
            }
        }.awaitAll()
        LibraryLoad(merged(servers), unreachable)
    }

    override suspend fun nextChange(server: SwarmDevice, all: List<SwarmDevice>): LibraryChange {
        val id = server.deviceId
        val baseline = catalogs[id] ?: return LibraryChange(null, false)
        return attempt(LibraryChange(null, true)) {
            val reply = send(server, PeerRequest("/catalog/changes?since=${baseline.thumbprint}"))
            when (reply.status) {
                204 -> LibraryChange(null, true)
                404 -> LibraryChange(null, false)
                200 -> {
                    val delta = SwarmJson.decodeFromString<CatalogManifest>(reply.body)
                    if (catalogs[id] !== baseline) return@attempt LibraryChange(null, true)
                    val next = if (delta.reset) delta else {
                        val entries = baseline.entries.associateBy { it.entryKey }.toMutableMap()
                        delta.removed.forEach { entries.remove(it) }
                        delta.entries.forEach { entries[it.entryKey] = it }
                        CatalogManifest(delta.thumbprint, entries.values.toList())
                    }
                    store(id, next)
                    LibraryChange(merged(all), true)
                }
                else -> LibraryChange(null, false)
            }
        }
    }

    override fun localUrl(serverId: String, path: String): String = native.proxy(serverId, path).orEmpty()

    override suspend fun preparePlayback(
        server: SwarmDevice,
        entryKey: String,
        startSecs: Long,
        capabilities: CapabilityProfile,
    ): PlaybackSource {
        val request = PeerRequest("/play/$entryKey", playback = PlaybackPreferences(capabilities, startSecs))
        val reply = send(server, request, 135_000)
        if (reply.status != 200) throw Exception(when (reply.status) {
            429 -> "The server is busy. Try again in a moment."
            503 -> "The server couldn't convert this title. Try again."
            else -> "The server couldn't prepare playback. Try again."
        })
        val plan = SwarmJson.decodeFromString<PlaybackPlan>(reply.body)
        val id = server.deviceId
        val url = localUrl(id, plan.path)
        if (url.isEmpty()) {
            stopPlayback(server, plan.sessionId)
            throw Exception("Couldn't open this stream. Try again.")
        }
        return PlaybackSource(
            url, plan.mode, plan.maxBitrate, plan.sessionId, plan.lyrics,
            plan.subtitles.map { it.copy(path = localUrl(id, it.path)) }.filter { it.path.isNotEmpty() },
        )
    }

    override suspend fun stopPlayback(server: SwarmDevice, sessionId: String) {
        val stop = PeerRequest("/stop/$sessionId")
        if (!attempt(false) { send(server, stop, 5_000).status == 200 }) {
            attempt(false) { send(server, stop, 5_000).status == 200 }
        }
    }

    override suspend fun report(server: SwarmDevice, report: ClientErrorReport) =
        attempt(false) { send(server, PeerRequest("/errors/report", errorReport = report)).status == 204 }

    override suspend fun resolvedProblems(server: SwarmDevice, clientId: String) =
        attempt(emptyList<ClientResolutionNotification>()) {
            val reply = send(server, PeerRequest("/notifications/$clientId"))
            if (reply.status == 200) SwarmJson.decodeFromString(reply.body) else emptyList()
        }

    override suspend fun dismissResolvedProblem(server: SwarmDevice, clientId: String, id: Long) {
        attempt(Unit) { send(server, PeerRequest("/notifications/$clientId/$id/dismiss")) }
    }

    override suspend fun like(server: SwarmDevice, like: LikeToggle) {
        attempt(Unit) { send(server, PeerRequest("/likes/toggle", like = like)) }
    }
}
