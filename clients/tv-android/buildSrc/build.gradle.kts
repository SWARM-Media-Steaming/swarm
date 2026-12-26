// Build logic for the Fire TV app: the credits shown under Settings, About.
plugins {
    `kotlin-dsl`
}

repositories {
    gradlePluginPortal()
    mavenCentral()
}

// Plain Kotlin that :app's unit tests compile too, so it is tested with them.
sourceSets.main { kotlin.srcDir("src/shared/kotlin") }

dependencies {
    implementation("org.yaml:snakeyaml:2.3")
}
