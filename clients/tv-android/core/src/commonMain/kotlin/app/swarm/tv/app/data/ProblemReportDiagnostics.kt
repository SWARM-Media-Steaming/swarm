/** The text a problem report carries, and what must never be in it. */
package app.swarm.tv.app.data

import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.catalog.displayTitle
import app.swarm.tv.core.rest.SwarmDevice

fun interface ProblemReportDiagnostics {
    /** Called on an IO dispatcher. Implementations must return useful fallback text instead of throwing. */
    fun collect(): String
}

const val MAX_RECENT_LOG_CHARS = 20_000

/**
 * Builds the diagnostic context shared by user-initiated problem reports and
 * automatic client errors. Automatic errors are not always tied to an asset
 * (catalog refresh failures, for example), so [entry] is optional while the
 * application, reporting-server, and runtime sections are always present.
 */
fun buildClientErrorContext(
    entry: MergedEntry?,
    device: SwarmDevice,
    screen: String,
    connectionMode: String,
    clientDeviceId: String?,
    clientMachineId: String,
    clientCertFingerprint: String,
    swarmId: String?,
    catalogEntryCount: Int,
    catalogServerCount: Int,
    unreachableServerIds: List<String>,
    playbackError: String?,
    pendingReportCount: Int,
    kidModeEnabled: Boolean,
    shuffleMode: String,
    minimizedTitle: String?,
    previewEntryKey: String?,
    errorDetails: String?,
    runtimeDiagnostics: String,
): String = buildString {
    appendLine("Application state")
    field("screen", screen)
    field("connection_mode", connectionMode)
    field("client_device_id", clientDeviceId ?: "unknown")
    field("client_machine_id", clientMachineId)
    field("client_cert_fingerprint", clientCertFingerprint)
    field("swarm_id", swarmId ?: "none")
    field("catalog_entries", catalogEntryCount)
    field("catalog_servers", catalogServerCount)
    field("unreachable_servers", unreachableServerIds.ifEmpty { listOf("none") }.joinToString())
    field("playback_error", playbackError ?: "none")
    field("pending_problem_reports", pendingReportCount)
    field("family_mode", kidModeEnabled)
    field("shuffle", shuffleMode)
    field("minimized_playback", minimizedTitle ?: "none")
    field("browse_preview_entry", previewEntryKey ?: "none")

    if (entry != null) {
        appendLine()
        appendLine("Asset")
        field("entry_key", entry.entry.entryKey)
        field("fingerprint", entry.entry.fingerprint)
        field("kind", entry.entry.kind.name.lowercase())
        field("display_title", entry.entry.displayTitle())
        field("library_title", entry.entry.title)
        field("sources", entry.sources.joinToString())
        field("size_bytes", entry.entry.size)
        field("duration_secs", entry.entry.durationSecs ?: "unknown")
        field("show", entry.entry.showTitle ?: "none")
        field("season_episode", "${entry.entry.season ?: "none"}/${entry.entry.episode ?: "none"}")
        field("artist_album_track", "${entry.entry.artist ?: "none"} / ${entry.entry.album ?: "none"} / ${entry.entry.trackNumber ?: "none"}")
        field("year", entry.entry.year ?: "unknown")
        field("rating", entry.entry.rating ?: "unknown")
        field("genres", entry.entry.genres.ifEmpty { listOf("none") }.joinToString())
        field(
            "video",
            entry.entry.video?.let { "codec=${it.codec}; ${it.width}x${it.height}; level=${it.level ?: "unknown"}; bitrate=${it.bitrate ?: "unknown"}" }
                ?: "none",
        )
        field(
            "audio",
            entry.entry.audio?.let { "codec=${it.codec}; channels=${it.channels}; bitrate=${it.bitrate ?: "unknown"}" } ?: "none",
        )
        field("artwork_etag", entry.entry.artworkEtag ?: "none")
    }

    appendLine()
    appendLine("Reporting server")
    field("device_id", device.deviceId)
    field("name", device.name)
    field("type", device.deviceType.name.lowercase())
    field("cert_fingerprint", device.certFingerprint)
    field("online", device.online)
    field("last_seen", device.lastSeenAt ?: "unknown")
    device.metadata.entries.sortedBy { it.key }.forEach { (key, value) -> field("metadata.$key", value) }

    if (!errorDetails.isNullOrBlank()) {
        appendLine()
        appendLine("Error details")
        appendLine(errorDetails.trim())
    }

    appendLine()
    append(runtimeDiagnostics)
}.trimEnd()

private val BEARER_TOKEN = Regex("(?i)\\bBearer\\s+[A-Za-z0-9._~+/=-]+")

/** A secret after its name, written as a header, as `name=value` or as JSON, which a log may have escaped or cut off. */
private val NAMED_SECRET = Regex(
    "(?i)(?<![A-Za-z0-9])(authorization|(?:access|poll|refresh|testing)[_ -]?token|password)" +
        "([\\\\\"']*\\s*[:=]\\s*|\\s+)(\"[^\"\\\\\n]*(?:\\\\.[^\"\\\\\n]*)*\"?|[^\\s,;]+)",
)

fun sanitizeAndBoundRecentLogs(raw: String, maxChars: Int = MAX_RECENT_LOG_CHARS): String {
    require(maxChars > 0)
    val redacted = raw
        .replace(BEARER_TOKEN, "Bearer <redacted>")
        .replace(NAMED_SECRET, "$1$2<redacted>")
        .trim()
    if (redacted.length <= maxChars) return redacted
    val tail = redacted.takeLast(maxChars)
    val firstCompleteLine = tail.indexOf('\n').takeIf { it >= 0 }?.let { tail.substring(it + 1) } ?: tail
    return "<older log output truncated>\n$firstCompleteLine"
}

private val LOOPBACK_URL = Regex("https?://(?:127\\.0\\.0\\.1|localhost)[^\\s\"']*")
private val IPV4_ADDRESS = Regex("(?<!\\d)(?<!\\d\\.)\\d{1,3}(?:\\.\\d{1,3}){3}(?!\\.?\\d)")

/** Either may be followed by a port or a plain colon. Eight groups or more, because a short port reads like a ninth. */
private val IPV6_ADDRESS = Regex(
    "(?<!\\w)(?:(?:[0-9A-Fa-f]{1,4}:){7,}[0-9A-Fa-f]{1,4}|" +
        "(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6})?::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6})?)(?!\\w)",
)

/**
 * Removes network addresses and tokens, including the loopback proxy's URLs,
 * whose path carries this launch's secret. The last step before a report from
 * a phone leaves the device, whatever part of the app wrote the text.
 */
fun redactForReport(text: String): String =
    sanitizeAndBoundRecentLogs(
        text.replace(LOOPBACK_URL, "<local playback address>")
            .replace(IPV4_ADDRESS, "<address>")
            .replace(IPV6_ADDRESS, "<address>"),
        maxChars = Int.MAX_VALUE,
    )

fun StringBuilder.field(name: String, value: Any) {
    append(name)
    append('=')
    appendLine(value.toString().replace('\r', ' ').replace('\n', ' '))
}
