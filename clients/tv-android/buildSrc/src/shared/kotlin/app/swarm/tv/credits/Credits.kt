/** Builds the two credit documents packaged in the app. No Gradle types: the app's tests call this too. */
package app.swarm.tv.credits

import java.io.ByteArrayInputStream
import javax.xml.parsers.DocumentBuilderFactory
import org.w3c.dom.Element
import org.yaml.snakeyaml.LoaderOptions
import org.yaml.snakeyaml.Yaml
import org.yaml.snakeyaml.constructor.SafeConstructor

/** A library's licence as its POM names it. */
data class DeclaredLicence(val name: String, val url: String)

data class Library(
    /** "group:name:version", or the file's name for one added as a file. */
    val coordinate: String,
    val licences: List<DeclaredLicence>,
    /** Licence and notice files found inside the library itself. */
    val packagedNotices: List<String> = emptyList(),
)

private enum class KnownLicence(val id: String, val title: String, val needsOwnNotice: Boolean) {
    APACHE_2("Apache-2.0", "Apache License 2.0", false),
    LGPL_3("LGPL-3.0", "GNU Lesser General Public License 3.0", false),

    /** MIT's text carries the copyright line, so each library brings its own. */
    MIT("MIT", "MIT License", true),

    /** Not a library's own licence: data bundled inside one (OkHttp's suffix list). */
    MPL_2("MPL-2.0", "Mozilla Public License 2.0", false),
}

private fun recognise(licence: DeclaredLicence): KnownLicence? {
    val name = licence.name.trim().lowercase()
    val url = licence.url.trim().lowercase().removePrefix("http://").removePrefix("https://").removePrefix("www.")
    return when {
        url.startsWith("apache.org/licenses/license-2.0") ||
            Regex("(the )?apache( software)? license,? (version )?2\\.0|apache-2\\.0").matches(name) -> KnownLicence.APACHE_2
        url.startsWith("gnu.org/licenses/lgpl-3.0") || name == "gnu lesser general public license v3" ||
            name == "lgpl-3.0" -> KnownLicence.LGPL_3
        url.startsWith("opensource.org/licenses/mit") || name == "mit license" || name == "mit" -> KnownLicence.MIT
        else -> null
    }
}

/** The `<licenses>` of one POM, and the coordinate of its parent if it names one. */
fun readPom(xml: ByteArray): Pair<List<DeclaredLicence>, String?> {
    val factory = DocumentBuilderFactory.newInstance()
    factory.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true)
    val project = factory.newDocumentBuilder().parse(ByteArrayInputStream(xml)).documentElement
    fun Element.children(tag: String): List<Element> =
        (0 until childNodes.length).mapNotNull { childNodes.item(it) as? Element }.filter { it.tagName == tag }
    fun Element.text(tag: String): String = children(tag).firstOrNull()?.textContent?.trim().orEmpty()

    val licences = project.children("licenses").flatMap { it.children("license") }
        .map { DeclaredLicence(it.text("name"), it.text("url")) }
    val parent = project.children("parent").firstOrNull()
        ?.let { "${it.text("groupId")}:${it.text("artifactId")}:${it.text("version")}" }
    return licences to parent
}

/**
 * The open-source document: every library, its notices, and each licence's full
 * text. Throws if any library's licence is unknown, so the build fails.
 *
 * [licenceTexts] is keyed by licence id and needs "GPL-3.0", SWARM's own.
 * [notices] is keyed by "group_name".
 */
fun openSourceCredits(
    libraries: List<Library>,
    licenceTexts: Map<String, String>,
    notices: Map<String, String>,
): String {
    val problems = mutableListOf<String>()
    val used = sortedSetOf("GPL-3.0")
    val entries = libraries.sortedBy { it.coordinate }.map { library ->
        val name = library.coordinate.substringBeforeLast(':')
        val noticeFile = name.replace(':', '_')
        val known = library.licences.firstNotNullOfOrNull(::recognise)
        val notice = notices[noticeFile]
        if (known == null) {
            val declared = library.licences.joinToString { "${it.name} ${it.url}".trim() }.ifEmpty { "none declared" }
            problems += "${library.coordinate}: no known licence ($declared)"
        } else if (known.needsOwnNotice && notice == null) {
            problems += "${library.coordinate}: ${known.id} needs its copyright notice in licenses/notices/$noticeFile.txt"
        } else {
            used += known.id
        }
        // A notice can put part of a library under another licence.
        if (library.packagedNotices.any { "Mozilla Public License, v. 2.0" in it }) used += KnownLicence.MPL_2.id
        buildString {
            appendLine("$name ${library.coordinate.substringAfterLast(':')}")
            append(known?.title.orEmpty())
            (listOfNotNull(notice) + library.packagedNotices).distinct().forEach { append("\n\n").append(it.trim()) }
        }
    }
    used.filter { it != KnownLicence.MIT.id && it !in licenceTexts }.forEach { problems += "licenses/ has no full text for $it" }
    check(problems.isEmpty()) { "Open-source credits are incomplete:\n" + problems.joinToString("\n") }

    val titles = KnownLicence.values().associate { it.id to it.title } + ("GPL-3.0" to "GNU General Public License 3.0")
    return buildString {
        append("SWARM is free software under the GNU General Public License, version 3 or later.\n")
        append("Its source code is at https://github.com/SWARM-Media-Steaming/swarm\n\n")
        append("It uses the open-source software below. The full licence texts follow the list.\n\n")
        append(entries.joinToString("\n\n"))
        // MIT's text is each library's own notice, printed with it above.
        used.filter { it != KnownLicence.MIT.id }.forEach { id ->
            append("\n\n===== ${titles.getValue(id)} =====\n\n")
            append(licenceTexts.getValue(id).trimEnd())
        }
        append('\n')
    }
}

/** The demo library's credits, from deploy/demo/content.yaml. */
fun demoCredits(contentYaml: String): String {
    val document = Yaml(SafeConstructor(LoaderOptions())).load<Any?>(contentYaml) as? Map<*, *>
    val entries = document?.get("entries") as? List<*>
    check(!entries.isNullOrEmpty()) { "The demo content list has no entries" }
    val credits = entries.map { raw ->
        val entry = raw as? Map<*, *> ?: error("A demo entry is not a mapping")
        fun field(name: String): String = entry[name]?.toString()?.trim()?.takeIf { it.isNotEmpty() }
            ?: error("Demo entry ${entry["id"]} has no $name")
        "${field("title")}\n${field("credit")}\n${field("license")}\n${field("license_url")}"
    }
    return "The films and music on the SWARM demo server are shared by their makers " +
        "under the licences below.\n\n" + credits.joinToString("\n\n") + "\n"
}
