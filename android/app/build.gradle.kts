// QR Kasa EET – Android app module.
//
// The whole app is Rust (logic + Slint UI) compiled by cargo-ndk into libqrkasa_app.so,
// which is packed next to the small Java MainActivity. Release signing reads environment
// variables so no secret is ever stored in the repository:
//   QRKASA_KEYSTORE, QRKASA_KEYSTORE_PASSWORD, QRKASA_KEY_ALIAS (default "qrkasa-eet"),
//   QRKASA_KEY_PASSWORD (default = keystore password)

plugins {
    id("com.android.application")
}

val rustRoot = rootProject.projectDir.parentFile
val jniLibsDir = layout.buildDirectory.dir("rustJniLibs")

// ---------------------------------------------------------------- version from git
// The same rules as the app (build.rs, src/version.rs): the version from the latest tag
// vX.Y.Z, development builds get the build number (commits since the tag) appended.
// versionCode = all commits, so it always grows (Google Play needs that);
// QRKASA_VERSION_CODE still overrides it.

/** Output of a git command in the repository, null when git or the repository is missing. */
fun git(vararg args: String): String? = try {
    val run = providers.exec {
        commandLine("git", *args)
        workingDir = rustRoot
        isIgnoreExitValue = true
    }
    if (run.result.get().exitValue == 0) run.standardOutput.asText.get().trim().ifEmpty { null } else null
} catch (e: Exception) {
    null
}

val gitTag = git("describe", "--tags", "--abbrev=0", "--match", "v[0-9]*")
val gitVersion = gitTag?.removePrefix("v") ?: "0.1.0"
val gitBuild = if (gitTag != null) git("rev-list", "--count", "$gitTag..HEAD") else git("rev-list", "--count", "HEAD")
val gitDirty = git("status", "--porcelain", "--untracked-files=no") != null
val gitReleased = !gitDirty && git("describe", "--tags", "--exact-match", "--match", "v[0-9]*", "HEAD") != null
val appVersionName = if (gitReleased || gitBuild == null) gitVersion else "$gitVersion.$gitBuild"
val appVersionCode = providers.environmentVariable("QRKASA_VERSION_CODE").orNull?.toInt()
    ?: git("rev-list", "--count", "HEAD")?.toInt()
    ?: 1

android {
    namespace = "cz.qrkasaeet.app"
    compileSdk = 36
    // the NDK that cargo-ndk uses too: ANDROID_NDK_VERSION, else the folder name of
    // ANDROID_NDK_ROOT / ANDROID_NDK_HOME (…/ndk/27.2.12479018)
    ndkVersion = System.getenv("ANDROID_NDK_VERSION")
        ?: (System.getenv("ANDROID_NDK_ROOT") ?: System.getenv("ANDROID_NDK_HOME"))?.let { File(it).name }
        ?: "27.2.12479018"

    defaultConfig {
        applicationId = "cz.qrkasaeet.app"
        minSdk = 26
        targetSdk = 36
        versionCode = appVersionCode
        versionName = appVersionName
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    signingConfigs {
        create("release") {
            val keystore = System.getenv("QRKASA_KEYSTORE")
            if (keystore != null) {
                storeFile = file(keystore)
                storePassword = System.getenv("QRKASA_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("QRKASA_KEY_ALIAS") ?: "qrkasa-eet"
                keyPassword = System.getenv("QRKASA_KEY_PASSWORD") ?: System.getenv("QRKASA_KEYSTORE_PASSWORD")
            }
        }
    }

    buildTypes {
        getByName("release") {
            isMinifyEnabled = false
            // without a release key the release build is signed with the debug key
            signingConfig = if (System.getenv("QRKASA_KEYSTORE") != null)
                signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDir(jniLibsDir)
        }
    }
}

dependencies {
    // Google sign-in for the Drive synchronisation (AuthorizationClient)
    implementation("com.google.android.gms:play-services-auth:21.2.0")
}

// ---------------------------------------------------------------- Rust → libqrkasa_app.so

fun registerCargoTask(name: String, release: Boolean) = tasks.register<Exec>(name) {
    group = "rust"
    description = "Builds the Rust library for Android with cargo-ndk"
    workingDir = rustRoot
    val args = mutableListOf(
        "cargo", "ndk",
        "--target", "arm64-v8a",
        "--platform", "26",
        "--output-dir", jniLibsDir.get().asFile.absolutePath,
        "build", "--lib",
    )
    if (release) args += "--release"
    commandLine(args)
    // Slint's Android backend compiles a small Java helper and needs android.jar:
    // hand it the SDK and the compileSdk platform Gradle already resolved.
    doFirst {
        environment("ANDROID_HOME", android.sdkDirectory.absolutePath)
        environment("ANDROID_JAR", android.bootClasspath.first { it.name == "android.jar" }.absolutePath)
    }
}

val cargoDebug = registerCargoTask("cargoBuildDebug", release = false)
val cargoRelease = registerCargoTask("cargoBuildRelease", release = true)

tasks.configureEach {
    when (name) {
        "mergeDebugJniLibFolders" -> dependsOn(cargoDebug)
        "mergeReleaseJniLibFolders" -> dependsOn(cargoRelease)
    }
}
