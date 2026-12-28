plugins {
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.android.application)
    alias(libs.plugins.ksp)
}

android {
    namespace = "app.swarm.tv"
    compileSdk = 36

    defaultConfig {
        applicationId = "app.swarm.tv"
        // Fire OS 6+ (2018+ devices) — see docs/PROTOCOL.md / the project
        // plan for why the floor isn't lower: Fire OS 5 predates the modern
        // Keystore/Compose/Media3 stack this app is built on.
        minSdk = 25
        // Amazon requires 36 for Fire OS 16 and refuses new apps and updates
        // below its minimum.
        targetSdk = 36
        // CI passes -PswarmVersionCode=<git height> / -PswarmVersionName=0.1.<h>
        // (same monotonic number the server release uses). Local builds also
        // default to the git height (commit count of HEAD), never a fixed
        // constant: a fixed low code made `installDebug` fail with
        // INSTALL_FAILED_VERSION_DOWNGRADE on any TV that already had a build
        // with a higher code, and the only workaround (uninstall) wipes the
        // TV's saved pairing/swarms. Falls back to 1 only if git is unavailable.
        val gitHeight = runCatching {
            providers.exec {
                commandLine("git", "rev-list", "--count", "HEAD")
                isIgnoreExitValue = true
            }.standardOutput.asText.get().trim().toIntOrNull()
        }.getOrNull()
        versionCode = (providers.gradleProperty("swarmVersionCode")
            .orElse(providers.environmentVariable("SWARM_VERSION_CODE"))
            .orNull?.toIntOrNull() ?: gitHeight ?: 1)
        versionName = providers.gradleProperty("swarmVersionName")
            .orElse(providers.environmentVariable("SWARM_VERSION_NAME"))
            .orNull ?: "0.1.0-dev"
        // Well above the 65536 method limit (Compose + Media3 + kwik +
        // coroutines + BouncyCastle land 16 dex files), so this is
        // required for the build to link at all.
        multiDexEnabled = true
        val rendezvousUrl = providers.gradleProperty("swarmRendezvousUrl")
            .orElse(providers.environmentVariable("SWARM_RENDEZVOUS_URL"))
            .orElse("https://stun.swarm-media.tv")
            .get()
            .replace("\\", "\\\\")
            .replace("\"", "\\\"")
        buildConfigField("String", "SWARM_RENDEZVOUS_URL", "\"$rendezvousUrl\"")

        // Instrumented UAT suite (androidTest) — see scripts/tv_uat_suite.sh
        // and the swarm-tv-uat-suite skill. Only the debug build carries the
        // testing-mode extras MainActivity reads (BuildConfig.DEBUG-gated),
        // so this suite only ever runs against debug installs, same as
        // tv_e2e_suite.sh.
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildFeatures { buildConfig = true }

    // Robolectric renders real screens in JVM unit tests (app/src/testDebug).
    testOptions { unitTests.isIncludeAndroidResources = true }

    // Release signing. CI decodes SWARM_ANDROID_KEYSTORE_BASE64 to
    // app/upload.keystore and provides the passwords; without them (local
    // release builds) Gradle falls back to the debug signing config so
    // `assembleRelease` still works. Only CI-signed artifacts are intended
    // for submission to the Amazon Appstore.
    val keystoreFile = rootProject.file("app/upload.keystore")
    signingConfigs {
        if (keystoreFile.exists()) {
            create("release") {
                storeFile = keystoreFile
                storePassword = (providers.environmentVariable("SWARM_ANDROID_KEYSTORE_PASSWORD").orNull ?: "")
                keyAlias = (providers.environmentVariable("SWARM_ANDROID_KEY_ALIAS").orNull ?: "")
                // keytool makes PKCS12 stores, whose keys share the store's password.
                keyPassword = storePassword
            }
        }
    }

    buildTypes {
        debug {
            // Gates MainActivity's automation hooks (testing-mode extras and
            // the instrumented-UAT helpers). Kept separate from
            // BuildConfig.DEBUG so the fast `uat` build below can carry them.
            buildConfigField("boolean", "TESTING_HOOKS", "true")
        }
        // What owners install: R8-optimized like `uat`, so it runs as fast as
        // the build tested on low-end Fire TVs. R8 can break reflection
        // without any error, so CI checks the built APK
        // (scripts/ci/check-fire-tv-apk.sh).
        release {
            isMinifyEnabled = true
            isShrinkResources = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "../proguard-shared.pro",
                "proguard-rules.pro",
            )
            buildConfigField("boolean", "TESTING_HOOKS", "false")
            signingConfig = if (keystoreFile.exists()) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
        // Performance-representative build for real Fire TV hardware.
        //
        // A debuggable APK runs with ART's AOT compilation disabled (the
        // device reports `run-from-apk`) and Compose without R8, which made
        // the debug install on a low-end Fire TV (MT7632, 1.7 GB, API 28)
        // feel far slower than the Roku client. `uat` is `release` (so
        // non-debuggable, R8-optimized, with a baseline profile) signed with the
        // debug key so it installs over a debug build in place (same
        // package, same signature, no data wipe). It adds TESTING_HOOKS so
        // tv_e2e_suite.sh / tv_uat_suite.sh run unchanged against it with
        // --skip-install after installing both APKs with -PswarmTestBuildType=uat.
        // It also keeps the library code the test APK links against, so R8
        // strips less here than from `release`.
        create("uat") {
            initWith(getByName("release"))
            isDebuggable = false
            isMinifyEnabled = true
            isShrinkResources = false // test-only resource refs must survive; negligible runtime cost
            buildConfigField("boolean", "TESTING_HOOKS", "true")
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += listOf("release")
            // On top of the release rules that initWith copied.
            proguardFiles("proguard-uat-test-support.pro")
            testProguardFiles("proguard-test-rules.pro")
        }
    }

    // Which build the instrumented UAT APK targets. Stays `debug` by default
    // because tv_uat_suite.sh (frozen) calls :app:assembleDebugAndroidTest /
    // :app:installDebugAndroidTest. Pass -PswarmTestBuildType=uat to get
    // :app:installUatAndroidTest for the fast build instead.
    testBuildType = providers.gradleProperty("swarmTestBuildType").orElse("debug").get()

    // Android code the phone and tablet app (clients/mobile) uses too.
    sourceSets.getByName("main").kotlin.srcDir("../android-shared/src/main/kotlin")

    // The credit generator's plain Kotlin, so :app's tests cover it.
    sourceSets.getByName("test").java.srcDir("../buildSrc/src/shared/kotlin")

    // The on-device throughput benchmark shares its measurements with the
    // JVM one in :core.
    sourceSets.getByName("androidTest").java.srcDir("../core/src/benchmark/kotlin")

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        resources.excludes.add("META-INF/*.version")
    }

    // `:app:lintDebug` currently crashes outright on this AGP 8.7.3 / Kotlin
    // 2.0.21 combination (IncompatibleClassChangeError deep in lint's own
    // Kotlin-analysis-API/UAST traversal — at least
    // NonNullableMutableLiveDataDetector and RememberInCompositionDetector
    // both hit it on unrelated code, so this is a toolchain version-skew
    // bug, not a real finding; `abortOnError` doesn't help since the
    // exception happens during analysis, before any result is produced).
    // `compileDebugKotlin`/`assembleDebug` both succeed cleanly and are the
    // real verification signal for now — revisit lint on the next AGP/
    // Kotlin bump. `checkReleaseBuilds = false` is what lets
    // `assembleRelease` (and thus the CI APK job) run at all, since it
    // otherwise triggers the same crash via `lintVitalRelease`.
    lint {
        checkReleaseBuilds = false
        abortOnError = false
    }

    // Fire TV Appstore submissions are APKs targeting armeabi-v7a / arm64-v8a
    // (see the project plan's Fire TV client section).
    splits {
        abi {
            isEnable = true
            reset()
            include("armeabi-v7a", "arm64-v8a")
            // Amazon wants one file for every Fire TV: the store build passes
            // -PswarmUniversalApk to add an APK holding both ABIs.
            isUniversalApk = providers.gradleProperty("swarmUniversalApk").isPresent
        }
    }
}

// The open-source and demo credits under Settings, About: generated from what
// each variant really ships and from the demo server's content list, so neither
// is kept by hand. An unknown licence fails the build (buildSrc).
androidComponents.onVariants { variant ->
    val credits = tasks.register<CreditsTask>("generate${variant.name.replaceFirstChar(Char::uppercase)}Credits") {
        demoContent.set(rootProject.file("../../deploy/demo/content.yaml"))
        gplText.set(rootProject.file("../../LICENSE"))
        licenceDir.set(rootProject.file("licenses"))
        readFrom(project, variant.runtimeConfiguration)
    }
    variant.sources.assets?.addGeneratedSourceDirectory(credits, CreditsTask::outputDir)
}

// Room writes a JSON snapshot of the schema at each version here on every
// build — the diffable history a migration-testing tool checks new
// Migration objects against (see MigrationTest and data/db/Migrations.kt's
// doc comment for the yoyo-style versioned-script convention this backs).
ksp {
    arg("room.schemaLocation", "$projectDir/schemas")
}

dependencies {
    implementation(project(":core"))

    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    // Installs the bundled baseline profile (src/main/baseline-prof.txt
    // plus the profiles shipped inside the Compose/AndroidX AARs) on
    // sideloaded installs, so startup and browse code is AOT-compiled
    // instead of interpreted. No effect on debuggable builds.
    implementation(libs.androidx.profileinstaller)

    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.ui.tooling.preview)
    debugImplementation(libs.compose.ui.tooling)
    // Phone-flavored Material3 alongside TV Material3, used only for the
    // one-time text entry (STUN URL, device name) that TV Material3 has no
    // component for — standard practice for TV apps' occasional free text.
    implementation(libs.compose.material3)

    implementation(libs.tv.material)
    implementation(libs.tv.foundation)

    implementation(libs.media3.exoplayer)
    implementation(libs.media3.common)
    implementation(libs.media3.hls)
    implementation(libs.media3.session)
    implementation(libs.media3.ui)

    // Artwork over the same peer QUIC connection as media, via the loopback
    // proxy. Coil 2.x, not 3.x: Coil 3's own dependencies need Kotlin
    // 2.2+, ahead of what this project is pinned to — 2.x does not, and
    // needs no separate network-engine artifact either (bundles OkHttp
    // fetching by default).
    implementation(libs.coil.compose)
    // Coil's GIF frame decoder — the base coil-compose artifact only handles
    // static formats, so an animated GIF (the player's loading indicator)
    // would otherwise render as its first frame and never animate.
    implementation(libs.coil.gif)

    // Relational on-device store for what the app remembers between
    // launches — the saved STUN connection (server URL, device name,
    // device id) and its joined swarms, plus app-level settings (artwork
    // cache TTL). See data/db/ for the schema and the migration
    // convention. Resume/watched state is a *separate* concern and
    // deliberately does NOT use Room — see AndroidWatchStateStore's doc
    // comment for why a plain key/value store fits that data better.
    implementation(libs.room.runtime)
    implementation(libs.room.ktx)
    ksp(libs.room.compiler)

    implementation(libs.security.crypto)

    implementation(libs.kotlinx.coroutines.android)
    // AndroidWatchStateStore talks to kotlinx.serialization directly
    // (encodeToString/decodeFromString) rather than only through :core's
    // SwarmJson value — :core's own dependency on this is `implementation`,
    // not exposed transitively, so :app needs it too.
    implementation(libs.kotlinx.serialization.json)

    testImplementation(libs.junit.jupiter)
    testImplementation(libs.kotlinx.coroutines.test)
    testImplementation("org.yaml:snakeyaml:2.3")
    // Debug only: the test activity comes from compose.ui.test.manifest below.
    testDebugImplementation(libs.robolectric)
    testDebugImplementation(libs.okhttp.mockwebserver)
    testDebugImplementation(libs.compose.ui.test.junit4)
    testDebugRuntimeOnly(libs.junit.vintage.engine)

    // Instrumented UAT suite (androidTest only) — see
    // clients/tv-android/app/src/androidTest/kotlin/app/swarm/tv/app/uat/
    // and the swarm-tv-uat-suite skill. Deliberately JUnit4 (not
    // junit-jupiter above): androidx.test's AndroidJUnitRunner and
    // Compose's createAndroidComposeRule are both JUnit4-only APIs.
    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.compose.ui.test.junit4)
    debugImplementation(libs.compose.ui.test.manifest)
    "uatImplementation"(libs.compose.ui.test.manifest)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.rules)
    androidTestImplementation(libs.androidx.test.uiautomator)
}

tasks.withType<Test>().configureEach { useJUnitPlatform() }
