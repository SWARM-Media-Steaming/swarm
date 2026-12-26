import app.swarm.tv.credits.Library
import app.swarm.tv.credits.demoCredits
import app.swarm.tv.credits.openSourceCredits
import app.swarm.tv.credits.readPom
import java.util.zip.ZipFile
import org.gradle.api.DefaultTask
import org.gradle.api.Project
import org.gradle.api.artifacts.Configuration
import org.gradle.api.artifacts.component.ModuleComponentIdentifier
import org.gradle.api.artifacts.component.ProjectComponentIdentifier
import org.gradle.api.attributes.Attribute
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.ListProperty
import org.gradle.api.provider.MapProperty
import org.gradle.api.tasks.CacheableTask
import org.gradle.api.tasks.Classpath
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction

/** Writes the assets `credits/open-source.txt` and `credits/demo-credits.txt`. */
@CacheableTask
abstract class CreditsTask : DefaultTask() {
    /** Each library's [Library.coordinate], in the order of [artifacts]. */
    @get:Input abstract val coordinates: ListProperty<String>
    @get:Classpath abstract val artifacts: ConfigurableFileCollection
    /** Each library's POM and its parents, by coordinate. A library added as a file has none. */
    @get:Input abstract val poms: MapProperty<String, String>
    @get:InputFile @get:PathSensitive(PathSensitivity.NONE) abstract val demoContent: RegularFileProperty
    @get:InputFile @get:PathSensitive(PathSensitivity.NONE) abstract val gplText: RegularFileProperty
    @get:InputDirectory @get:PathSensitive(PathSensitivity.RELATIVE) abstract val licenceDir: DirectoryProperty
    @get:OutputDirectory abstract val outputDir: DirectoryProperty

    @TaskAction
    fun generate() {
        val poms = poms.get()
        val libraries = coordinates.get().zip(artifacts.files.toList()).map { (coordinate, file) ->
            var next: String? = coordinate
            var licences = emptyList<app.swarm.tv.credits.DeclaredLicence>()
            while (next != null && licences.isEmpty()) {
                val (found, parent) = poms[next]?.let { readPom(it.toByteArray()) } ?: break
                licences = found
                next = parent
            }
            Library(coordinate, licences, packagedNotices(file))
        }
        val licenceRoot = licenceDir.get().asFile
        val texts = licenceRoot.listFiles { file -> file.extension == "txt" }.orEmpty()
            .associate { it.nameWithoutExtension to it.readText() } + ("GPL-3.0" to gplText.get().asFile.readText())
        val notices = licenceRoot.resolve("notices").listFiles().orEmpty()
            .associate { it.nameWithoutExtension to it.readText() }

        val credits = outputDir.get().asFile.resolve("credits")
        credits.mkdirs()
        credits.resolve("open-source.txt").writeText(openSourceCredits(libraries.distinctBy { it.coordinate }, texts, notices))
        credits.resolve("demo-credits.txt").writeText(demoCredits(demoContent.get().asFile.readText()))
    }

    /** The LICENSE and NOTICE files a jar carries, which its licence may require to be shown. */
    private fun packagedNotices(file: java.io.File): List<String> = ZipFile(file).use { zip ->
        val wanted = Regex("(?i)(.*/)?(notice|license|copying)(\\.txt|\\.md)?")
        zip.entries().asSequence()
            .filter { !it.isDirectory && wanted.matches(it.name) }
            .sortedBy { it.name }
            .map { entry -> zip.getInputStream(entry).use { it.readBytes().decodeToString() }.trim() }
            // The full Apache text is printed once, at the end.
            .filterNot { it.startsWith("Apache License") && it.contains("TERMS AND CONDITIONS") }
            .toList()
    }
}

/** Points [task] at exactly what [classpath], a variant's runtime classpath, puts in the app. */
fun CreditsTask.readFrom(project: Project, classpath: Configuration) {
    val libraries = classpath.incoming.artifactView {
        attributes.attribute(Attribute.of("artifactType", String::class.java), "android-classes-jar")
        // Our own modules are not third-party software; what they pull in still is.
        componentFilter { it !is ProjectComponentIdentifier }
    }.artifacts
    artifacts.from(libraries.artifactFiles)
    val found = libraries.resolvedArtifacts.map { results -> results.map { it.id.componentIdentifier } }
    coordinates.set(found.map { ids -> ids.map { (it as? ModuleComponentIdentifier)?.coordinate ?: it.displayName } })
    poms.set(found.map { ids -> project.pomsFor(ids.filterIsInstance<ModuleComponentIdentifier>().map { it.coordinate }) })
}

private val ModuleComponentIdentifier.coordinate get() = "$group:$module:$version"

private fun Project.pomsFor(coordinates: List<String>): Map<String, String> {
    val poms = sortedMapOf<String, String>()
    val pending = ArrayDeque(coordinates)
    while (pending.isNotEmpty()) {
        val coordinate = pending.removeFirst()
        if (coordinate in poms) continue
        val pom = configurations.detachedConfiguration(dependencies.create("$coordinate@pom")).singleFile
        poms[coordinate] = pom.readText()
        readPom(pom.readBytes()).second?.let(pending::add)
    }
    return poms
}
