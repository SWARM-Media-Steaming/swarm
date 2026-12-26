// Makes Gradle builds of one project in one checkout take turns. Applied by the
// Fire TV and the phone and tablet settings files.
//
// Gradle doesn't stop two processes from writing the same build/ folders: one
// deletes class files while the other is reading them, and it fails with
// "Failed to create MD5 hash for file ... as it does not exist". That happens
// when test suites or a terminal and Android Studio build at the same time.
import java.io.RandomAccessFile

abstract class BuildLock : BuildService<BuildLock.Params>, AutoCloseable {
    interface Params : BuildServiceParameters {
        val lockFile: RegularFileProperty
    }

    private val channel = parameters.lockFile.get().asFile.let { file ->
        file.parentFile.mkdirs()
        RandomAccessFile(file, "rw").channel
    }

    init {
        if (channel.tryLock() == null) {
            println("Waiting for another Gradle build of this project to finish...")
            channel.lock()
        }
    }

    // Gradle closes the service when the build ends; closing releases the lock.
    // The operating system releases it too if the build is killed.
    override fun close() = channel.close()
}

gradle.sharedServices.registerIfAbsent("swarmBuildLock", BuildLock::class) {
    parameters.lockFile.set(File(rootDir, ".gradle/swarm-build.lock"))
}.get()
