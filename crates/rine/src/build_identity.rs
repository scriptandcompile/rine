//! The build identity this binary carries out of its own crate.
//!
//! Provenance (roadmap R1, issue #8) starts with a stamped version string:
//! the build script captures the revision of the git tree it compiled from
//! (the `rine-build-stamp` crate), and `--version` prints it. The harness
//! preflight parses that string, so its shape is a wire contract spelled by
//! [`VERSION_PATTERN`]; keep the stamping code and the pattern in step.

/// The semver the package metadata declares for this build.
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The short revision this build ran from. The build script stamps it from
/// git, or `unknown` when no git tree backs the build so packaged and tarball
/// builds still stamp.
pub const BUILD_REVISION: &str = env!("RINE_BUILD_REVISION");

/// Whether the tree carried uncommitted changes at compile time; the build
/// script stamps `1` or `0`. This reads the stamp's first byte because `str`
/// has no `const` equality yet.
pub const BUILD_DIRTY: bool = is_stamp_true(env!("RINE_BUILD_DIRTY"));

/// The target triple this binary was compiled for, which the build script
/// stamps from Cargo's `TARGET`. The run record names it the host triple,
/// because it says which runtime — launcher or x86 helper — served the run.
// The launcher names this in its run record; the process-seam test harnesses
// that include this file by path read the version string only, hence allow.
#[allow(dead_code)]
pub const HOST_TRIPLE: &str = env!("RINE_BUILD_HOST_TRIPLE");

const fn is_stamp_true(value: &str) -> bool {
    value.as_bytes()[0] == b'1'
}

/// The whole version string as `--version` prints it: the command name, the
/// semver, a `+` introducing semver build metadata that carries the build
/// revision, and the `-dirty` marker. The revision stays inside semver's
/// build-metadata alphabet (alphanumerics and `-`), so a stamped version
/// string is a legal version.
///
/// Capture groups hand a consumer the semver, the revision, and the dirty
/// marker. Four hex characters is git's abbreviation floor: a short revision
/// shrinks when the object database needs no more, so a CI clone may stamp
/// fewer than the default seven. Tests in this module and the launcher's
/// `--version` process test parse with this pattern, as the harness preflight
/// does; nothing in the binary matches its own version string, hence the
/// pattern is test-only.
#[cfg(test)]
pub const VERSION_PATTERN: &str = r"^rine (\d+\.\d+\.\d+)\+([0-9a-f]{4,40}|unknown)(-dirty)?$";

/// The version string this build reports: [`stamped_version`] over what the
/// build script stamped. Built once because clap takes a `&'static str` for
/// `--version`, and prints the command name ahead of it.
pub fn version_string() -> &'static str {
    // Owner: the launcher's `--version` lane. Stays process-wide: build
    // identity — one stamp describes the build, not a run. No handle space.
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| stamped_version(CRATE_VERSION, BUILD_REVISION, BUILD_DIRTY))
}

/// Stamps a version string from a semver, a build revision, and whether the
/// tree was dirty. The dirty marker rides the revision because the `+` marks
/// build metadata, not the version.
fn stamped_version(crate_version: &str, build_revision: &str, dirty: bool) -> String {
    let revision = if dirty {
        format!("{build_revision}-dirty")
    } else {
        build_revision.to_owned()
    };
    format!("{crate_version}+{revision}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parses(line: &str) -> bool {
        regex::Regex::new(VERSION_PATTERN)
            .expect("the version pattern must compile")
            .is_match(line)
    }

    #[test]
    fn clean_tree_stamps_the_revision() {
        assert_eq!(stamped_version("0.1.4", "1a2b3c4", false), "0.1.4+1a2b3c4");
    }

    #[test]
    fn dirty_tree_marks_the_revision() {
        assert_eq!(
            stamped_version("0.1.4", "1a2b3c4", true),
            "0.1.4+1a2b3c4-dirty"
        );
    }

    #[test]
    fn no_git_tree_still_stamps() {
        assert_eq!(stamped_version("0.1.4", "unknown", false), "0.1.4+unknown");
    }

    #[test]
    fn every_stamp_parses_with_the_preflight_pattern() {
        assert!(parses("rine 0.1.4+1a2b3c4"));
        assert!(parses("rine 0.1.4+1a2b3c4-dirty"));
        assert!(parses("rine 0.1.4+unknown"));
        assert!(parses("rine 0.1.4+9d5f"));
        assert!(parses(
            "rine 0.1.4+0123456789abcdef0123456789abcdef01234567"
        ));
    }

    #[test]
    fn an_unstamped_version_is_not_a_stamp() {
        assert!(!parses("rine 0.1.4"));
        assert!(!parses("rine 0.1.4 1a2b3c4"));
        assert!(!parses("rine 0.1.4+1a"));
        assert!(!parses("rine 0.1.4+9d5"));
        assert!(!parses("rine 0.1.4+1a2b3c4-dirt"));
        assert!(!parses("rine v0.1.4+1a2b3c4"));
        assert!(!parses("xine 0.1.4+1a2b3c4"));
    }

    #[test]
    fn this_build_stamps_a_parseable_version_string() {
        // clap prints `--version` as `<name> <version>`; the pattern matches
        // the version string a preflight reads, so the name leads.
        assert!(parses(&format!("rine {}", version_string())));
    }
}
