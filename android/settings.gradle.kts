// Android shell around the Rust app: a small Java activity + the Rust library (built by
// cargo-ndk, see app/build.gradle.kts). Build with `cargo xtask build android` from the
// project root, or `gradle assembleDebug` / `./gradlew assembleDebug` in this folder.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "qrkasa-eet"
include(":app")
