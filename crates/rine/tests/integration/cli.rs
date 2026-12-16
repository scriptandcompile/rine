//! The launcher's own command-line surface: flags rine answers without a
//! guest. Issue #8 pins the `--version` version string as provenance, so the
//! pattern the harness preflight parses lives in `src/build_identity.rs` and is
//! included here rather than restated.

#[path = "../../src/build_identity.rs"]
mod build_identity;
#[path = "../../build_stamp.rs"]
mod build_stamp;

use regex::Regex;

use super::common::{run_rine_flags, unique_temp_dir};

#[test]
fn version_answers_the_build_identity_on_a_clean_wire() {
    let output = run_rine_flags(&["--version"]);

    assert!(
        output.status.success(),
        "--version exited with {}, expected 0",
        output.status
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        stdout.trim_end_matches('\n').lines().count(),
        1,
        "--version must print one version string, got {stdout:?}"
    );
    assert!(
        Regex::new(build_identity::VERSION_PATTERN)
            .expect("the version pattern must compile")
            .is_match(stdout.trim_end_matches('\n')),
        "--version stdout {stdout:?} does not parse as a stamped version string"
    );
    assert_eq!(
        output.stderr,
        // Explicit element type: some sibling module's use of `serde_json::Value`
        // (the record tests parse JSON) leaves this `Vec::new()` to the
        // `PartialEq` candidate set, and rustc's inference declines to pick `u8`.
        Vec::<u8>::new(),
        "--version must leave stderr to the guest and its harness"
    );
}

#[test]
fn build_stamp_falls_back_to_unknown_without_a_git_tree() {
    let outside = unique_temp_dir("rine-no-git-tree");

    let stamp = build_stamp::BuildStamp::capture(&outside);

    assert_eq!(stamp.revision, "unknown");
    assert!(!stamp.dirty);
}
