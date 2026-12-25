/**
 * Tells a server's owner about a problem seen on this device, and shows when
 * they say it is resolved. A report goes to one server, over the same private
 * connection as playback, and names nothing about the viewer's other servers.
 */
package app.swarm.mobile.report

import app.swarm.mobile.NoticeKind
import app.swarm.mobile.Notices
import app.swarm.mobile.connect.Servers
import app.swarm.mobile.connect.fingerprint
import app.swarm.mobile.connect.homeOnly
import app.swarm.mobile.connect.onThisNetwork
import app.swarm.mobile.data.ResolvedProblem
import app.swarm.mobile.data.SavedState
import app.swarm.mobile.library.Library
import app.swarm.mobile.platform.Platform
import app.swarm.tv.app.data.ProblemReportCategory
import app.swarm.tv.app.data.buildClientErrorContext
import app.swarm.tv.app.data.redactForReport
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.peer.ClientErrorReport
import app.swarm.tv.core.rest.SwarmDevice
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val MAX_WAITING = 20

class ProblemReporter(
    private val platform: Platform,
    private val saved: SavedState,
    private val servers: Servers,
    private val library: Library,
    private val notices: Notices,
    private val scope: CoroutineScope,
    private val background: CoroutineDispatcher,
    private val deviceName: () -> String,
    /** The screen that is up, for the report. */
    private val screen: () -> String,
) {
    private class Waiting(val server: SwarmDevice, val report: ClientErrorReport)

    private val waiting = ArrayDeque<Waiting>()

    /** Something the viewer noticed and chose to report. */
    fun byViewer(entry: MergedEntry, category: ProblemReportCategory, playingFrom: SwarmDevice? = null) {
        val server = playingFrom
            ?: servers.usable.value.firstOrNull { it.deviceId == entry.primarySource }
            ?: library.sourcesOf(entry).firstOrNull()
        if (server == null) {
            notices.show("Couldn't send the report because its server isn't available.", NoticeKind.ERROR)
            return
        }
        if (servers.isDemo(server)) {
            notices.show("The demo server doesn't take problem reports.", NoticeKind.WARNING)
            return
        }
        scope.launch {
            val sent = send(server, category.reportMessage(platform.device.platform.replaceFirstChar(Char::uppercase) + " app"), entry, null)
            notices.show(
                if (sent) "${category.label} problem report sent." else "${category.label} problem report will be sent when ${server.name} is back.",
                if (sent) NoticeKind.SUCCESS else NoticeKind.WARNING,
            )
        }
    }

    /** Something that failed by itself. */
    fun automatic(server: SwarmDevice, message: String, entry: MergedEntry? = null, detail: String? = null) {
        if (!servers.isDemo(server)) scope.launch { send(server, message, entry, detail) }
    }

    /** For something that would otherwise be reported again on every retry. */
    fun automaticOnce(server: SwarmDevice, message: String) {
        if (waiting.none { it.server.deviceId == server.deviceId && it.report.message == message }) automatic(server, message)
    }

    private suspend fun send(server: SwarmDevice, message: String, entry: MergedEntry?, detail: String?): Boolean {
        // The server is told about its own copy, not about the viewer's other servers.
        val own = entry?.copy(
            sources = listOf(server.deviceId),
            entry = entry.copyOn(server.deviceId),
            copies = emptyMap(),
        )
        val route = when {
            server.onThisNetwork -> "home"
            server.homeOnly -> "home only"
            else -> "away"
        }
        val failure = servers.failureOf(server)
        val context = buildClientErrorContext(
            entry = own,
            // Its addresses are not needed to tell what went wrong.
            device = server.copy(metadata = emptyMap()),
            screen = screen(),
            connectionMode = route,
            clientDeviceId = library.clientId,
            clientMachineId = platform.device.machineId,
            clientCertFingerprint = platform.device.certFingerprint,
            swarmId = saved.roster.value.firstOrNull { it.fingerprint == server.fingerprint }?.swarmIds?.firstOrNull(),
            catalogEntryCount = library.view.value.entries.size,
            catalogServerCount = servers.usable.value.size,
            unreachableServerIds = listOfNotNull(server.deviceId.takeIf { failure != null }),
            playbackError = null,
            pendingReportCount = waiting.size,
            kidModeEnabled = saved.kidMode.value?.enabled == true,
            shuffleMode = "unknown",
            minimizedTitle = null,
            previewEntryKey = null,
            errorDetails = listOfNotNull(
                failure?.let { "connection_failure=${it.name.lowercase()}" },
                "mobile_data=${platform.network.state.value.mobileData}",
                detail,
            ).joinToString("\n"),
            runtimeDiagnostics = withContext(background) { platform.diagnostics.collect() },
        )
        val report = ClientErrorReport(
            deviceId = library.clientId,
            deviceName = deviceName(),
            entryKey = own?.entry?.entryKey,
            assetTitle = entry?.entry?.displayTitle(),
            kind = entry?.entry?.kind?.name?.lowercase(),
            message = redactForReport(message),
            context = redactForReport(context),
            occurredAtMs = platform.now(),
        )
        if (platform.servers.report(server, report)) return true
        waiting.addLast(Waiting(server, report))
        while (waiting.size > MAX_WAITING) waiting.removeFirst()
        return false
    }

    /** Sends what could not be sent before, and asks what has been resolved. */
    suspend fun sync() {
        val clientId = library.clientId
        repeat(waiting.size) {
            val next = waiting.removeFirstOrNull() ?: return@repeat
            if (!servers.isReachable(next.server.deviceId) || !platform.servers.report(next.server, next.report)) {
                waiting.addLast(next)
            }
        }
        for (server in servers.usable.value.filter { servers.isReachable(it.deviceId) }) {
            for (resolved in platform.servers.resolvedProblems(server, clientId)) {
                val problem = ResolvedProblem(
                    serverFingerprint = server.fingerprint,
                    serverId = server.deviceId,
                    serverName = server.name,
                    id = resolved.id,
                    title = resolved.assetTitle,
                    message = resolved.originalMessage,
                    comments = resolved.comments?.takeIf(String::isNotBlank),
                    resolvedAtMs = resolved.resolvedAtMs,
                )
                if (saved.addResolvedProblem(problem)) {
                    val subject = problem.title?.let { "\"$it\"" } ?: "Your reported problem"
                    notices.show("$subject was resolved." + problem.comments?.let { " $it" }.orEmpty(), NoticeKind.SUCCESS)
                }
            }
        }
    }

    fun dismiss(problem: ResolvedProblem) {
        saved.resolvedProblems.value = saved.resolvedProblems.value.map {
            if (it.key == problem.key) it.copy(dismissed = true) else it
        }
        val server = servers.usable.value.firstOrNull { it.fingerprint == problem.serverFingerprint } ?: return
        scope.launch { platform.servers.dismissResolvedProblem(server, library.clientId, problem.id) }
    }
}
