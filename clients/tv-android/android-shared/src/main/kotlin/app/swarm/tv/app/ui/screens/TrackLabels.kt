/** What to call the audio and subtitle tracks a file holds. */
@file:androidx.annotation.OptIn(UnstableApi::class)

package app.swarm.tv.app.ui.screens

import androidx.media3.common.Format
import androidx.media3.common.util.UnstableApi
import java.util.Locale

/**
 * Falls back to a numbered "Audio N" label, mirroring [subtitleTrackLabel],
 * when the container has neither a language tag nor a track name. Without
 * the index, every untagged track collapsed to the same literal "Default
 * audio" string, and `distinctByLabel` then discarded all but one of them —
 * silently hiding the rest of a multi-track file's audio from the picker
 * (#278: an untagged Spanish+English MKV only ever exposed one track).
 */
internal fun audioTrackLabel(format: Format, index: Int): String =
    audioTrackLabel(format.language, format.label, index)

internal fun audioTrackLabel(language: String?, label: String?, index: Int): String =
    language?.takeIf(::isMeaningfulTrackMetadata)?.let(::languageDisplayName)
        ?: label?.takeIf(::isMeaningfulTrackMetadata)
        ?: "Audio ${index + 1}"

internal fun isMeaningfulTrackMetadata(value: String): Boolean {
    val normalized = value.trim().lowercase()
    return normalized.isNotBlank()
        && normalized !in setOf("und", "undefined", "undetermined", "unknown")
        // FFmpeg disambiguates multiple unnamed HLS renditions as `und`,
        // `und1`, `und2`, … and Media3 may surface those same renditions as
        // `audio_1`, `audio_2`, … . Those are transport identifiers, not
        // labels a viewer should see; retain the numbered Audio N fallback.
        && !(normalized.startsWith("und") && normalized.drop(3).all(Char::isDigit))
        && !Regex("audio[_ -]?\\d+").matches(normalized)
}

internal fun subtitleTrackLabel(format: Format, index: Int): String =
    format.label?.takeIf(String::isNotBlank)
        ?: format.language?.takeIf(String::isNotBlank)?.let(::languageDisplayName)
        ?: "Subtitle ${index + 1}"

internal fun languageDisplayName(code: String, displayLocale: Locale = Locale.getDefault()): String {
    val normalized = code.trim().replace('_', '-')
    val locale = Locale.forLanguageTag(normalized)
    return locale.getDisplayLanguage(displayLocale)
        .takeIf { it.isNotBlank() && !it.equals(normalized, ignoreCase = true) }
        ?: code.uppercase()
}

/** Preserve every real audio stream while making repeated display labels
 * distinguishable. Two tracks called "English" are not necessarily duplicate
 * streams (commentary, alternate mix, different codec), so label equality can
 * never be used to discard one. */
internal fun distinctAudioLabels(labels: List<String>): List<String> {
    val totals = labels.groupingBy { it.trim().lowercase() }.eachCount()
    val seen = mutableMapOf<String, Int>()
    return labels.map { label ->
        val key = label.trim().lowercase()
        if (totals[key] == 1) {
            label
        } else {
            val number = (seen[key] ?: 0) + 1
            seen[key] = number
            "$label $number"
        }
    }
}
