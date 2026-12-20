//! Issue #51: a guest's drive letters land where the run's filesystem
//! section says. The process seam spawns the built launcher against a
//! fixture, and the assertions read the host directories the guest wrote to,
//! so the mapping is pinned from the guest's side.

use std::path::Path;

use crate::common::{fixture, fixture_arch, run_rine_with_env, unique_temp_dir, x86_helper};

/// Asserts the payload one guest path must hold, so a missing file says
/// which host path the mapping dropped it on.
fn assert_payload(host: &Path, expected: &str) {
    let written = std::fs::read_to_string(host)
        .unwrap_or_else(|error| panic!("{} must hold the guest's file: {error}", host.display()));
    assert_eq!(
        written,
        expected,
        "{} holds the bytes the guest wrote",
        host.display()
    );
}

#[test]
fn a_guest_write_lands_at_the_drive_mapping_its_config_names() {
    // The x86 lane pins the same lane through the `rine32` dispatch path
    // (issue #51): the helper loads the same config and publishes it for
    // its own file layer.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 drive-mapping lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("mapped_drive");

    // The host directories the lane author controls for two drive letters,
    // one of them with a non-ASCII host path — the calxgloss wire contract's
    // host-path tolerance (issue #51).
    let host = unique_temp_dir("drive-mapping-host");
    let mapped = host.join("games");
    let non_ascii = host.join("ünïcödé");
    let scratch = unique_temp_dir("drive-mapping-root");
    let home = unique_temp_dir("drive-mapping-home");

    // An unmapped drive falls back to `default_root`, and rine creates no
    // directory the run did not name: the lane seeds the fallback drive's
    // host dir up front, the way a migrated state tree already carries its
    // drive directories (issue #49).
    let default_root = scratch.join("fs");
    std::fs::create_dir_all(&mapped).expect("the mapped drive's host dir must be creatable");
    std::fs::create_dir_all(&non_ascii).expect("the mapped drive's host dir must be creatable");
    std::fs::create_dir_all(default_root.join("f"))
        .expect("the fallback drive's host dir must be creatable");

    let lane = unique_temp_dir("drive-mapping-lane").join("lane.toml");
    std::fs::write(
        &lane,
        format!(
            "[filesystem]\ndefault_root = \"{}\"\n\n[filesystem.drives]\nD = \"{}\"\nE = \"{}\"\n",
            default_root.display(),
            mapped.display(),
            non_ascii.display()
        ),
    )
    .expect("the named config file must be writable");

    // The config arrives by flag, so the run is hermetic (issue #50) and
    // names its own record destination.
    let record = unique_temp_dir("drive-mapping-record").join("run.json");
    let output = run_rine_with_env(
        &guest,
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &[
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "RINE_STATE_DIR",
                scratch.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "RINE_RUN_RECORD",
                record.to_str().expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the guest must reach its drive-mapping probe, stderr: {stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("drive mapping ok"),
        "the guest must read back each mapped path, stdout: {stdout}"
    );

    // The mapped letters write through to the host directories the config
    // named, and `default_root` catches the letter that has no mapping.
    assert_payload(&mapped.join("mapped_probe.txt"), "mapped drive");
    assert_payload(&non_ascii.join("non_ascii_probe.txt"), "non-ascii host");
    assert_payload(
        &default_root.join("f").join("fallback_probe.txt"),
        "default root",
    );

    // The `default_root` the config names outranks the state tree's own
    // drive root: the scratch root holds no `drives` directory after the
    // run.
    assert!(
        !scratch.join("drives").exists(),
        "{} keeps no drive state when the config names a default root",
        scratch.display()
    );
    assert!(
        !home.join(".rine").exists(),
        "the scratch home must hold no drive state under {}",
        home.display()
    );
}
