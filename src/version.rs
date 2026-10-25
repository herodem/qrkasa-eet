//! The app version. Everything comes from git at build time (build.rs), nothing is edited by
//! hand:
//! - the version number from the latest tag `vX.Y.Z` (new version: `git tag v0.2.0`,
//!   `git push --tags`),
//! - the build number = commits since that tag (starts again after a new version),
//! - the short commit hash and date, whether there were uncommitted changes.
//!
//! Without git (e.g. a build from a downloaded archive) the version from Cargo.toml stays.
//! Android takes its versionName / versionCode from git the same way (android/app/build.gradle.kts).

/// Version number, e.g. 0.1.0.
pub const VERSION: &str = match option_env!("QRKASA_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

/// Build number (commits since the tag); empty = unknown.
pub const BUILD: &str = match option_env!("QRKASA_BUILD") {
    Some(v) => v,
    None => "",
};

/// Short commit hash.
pub const COMMIT: &str = match option_env!("QRKASA_COMMIT") {
    Some(v) => v,
    None => "",
};

/// Commit date YYYY-MM-DD.
pub const DATE: &str = match option_env!("QRKASA_DATE") {
    Some(v) => v,
    None => "",
};

/// Built with uncommitted changes?
pub fn dirty() -> bool {
    option_env!("QRKASA_DIRTY") == Some("1")
}

/// Released version: built exactly from the commit with the tag vX.Y.Z (no changes on top).
/// Otherwise a development version (with the build number).
pub fn released() -> bool {
    option_env!("QRKASA_RELEASED") == Some("1")
}

/// Debug build (`cargo build` / `cargo run`), not `--release`?
pub fn debug() -> bool {
    cfg!(debug_assertions)
}

/// Short, for the window title: released 0.1.0, development 0.1.0 (build 12), with
/// uncommitted changes 0.1.0 (build 12+), a debug build also "debug".
pub fn short() -> String {
    let build = if released() { "" } else { BUILD };
    short_of(VERSION, build, dirty(), debug())
}

/// Full, for the settings: 0.1.0 (build 12, a1b2c3d, 25. 10. 2026, uncommitted changes,
/// debug build).
pub fn full(lang: &str) -> String {
    let build = if released() { "" } else { BUILD };
    full_of(lang, VERSION, build, COMMIT, DATE, dirty(), debug())
}

fn short_of(version: &str, build: &str, dirty: bool, debug: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !build.is_empty() {
        let plus = if dirty { "+" } else { "" };
        parts.push(format!("build {build}{plus}"));
    }
    if debug {
        parts.push("debug".into());
    }
    with_parts(version, parts)
}

fn full_of(lang: &str, version: &str, build: &str, commit: &str, date: &str, dirty: bool, debug: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !build.is_empty() {
        parts.push(format!("build {build}"));
    }
    if !commit.is_empty() {
        parts.push(commit.to_string());
    }
    if let Some(d) = date_text(lang, date) {
        parts.push(d);
    }
    if dirty {
        parts.push(crate::i18n::t(lang, "version.dirty"));
    }
    if debug {
        parts.push(crate::i18n::t(lang, "version.debug"));
    }
    with_parts(version, parts)
}

fn with_parts(version: &str, parts: Vec<String>) -> String {
    if parts.is_empty() {
        version.to_string()
    } else {
        format!("{version} ({})", parts.join(", "))
    }
}

/// 2026-10-25 → 25. 10. 2026 (Czech), unchanged in English.
fn date_text(lang: &str, iso: &str) -> Option<String> {
    let mut it = iso.split('-');
    let y: u32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    Some(if lang == "en" { format!("{y}-{m:02}-{d:02}") } else { format!("{d}. {m}. {y}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions() {
        assert_eq!(short_of("0.1.0", "12", true, true), "0.1.0 (build 12+, debug)");
        assert_eq!(short_of("0.1.0", "12", false, false), "0.1.0 (build 12)");
        assert_eq!(short_of("0.1.0", "", false, false), "0.1.0");
        assert_eq!(
            full_of("cs", "0.1.0", "12", "a1b2c3d", "2026-10-25", false, false),
            "0.1.0 (build 12, a1b2c3d, 25. 10. 2026)"
        );
        assert_eq!(full_of("en", "0.1.0", "", "a1b2c3d", "2026-10-05", false, false), "0.1.0 (a1b2c3d, 2026-10-05)");
        assert!(!VERSION.is_empty());
    }
}
