//! Issue #68 (roadmap R7d): the session's guest-environment control answers
//! the kernel32 environment implementations. These lanes drive the process
//! seam — the built launcher with the config arriving by flag — while the
//! session inputs themselves (`with_injected_env`, `with_host_env_allowlist`)
//! ride the embedded lane in `embed_session.rs`.
//!
//! What the fixture reads is the guest's answer, not the launcher's: a config
//! `[environment]` override lands before the exec seam and answers the
//! `GetEnvironmentVariable` lane and the cached `GetEnvironmentStringsW`
//! block; a host variable the run carries with no session control naming it
//! hides from the guest's environment view while the launcher keeps every
//! variable it needs to resolve providers and load the guest; and the store's
//! seeded Windows variables still answer, so today's environment lanes pass
//! unchanged on both arches.

use std::path::Path;

use crate::common::{fixture, fixture_arch, run_rine_with_env, unique_temp_dir, x86_helper};

/// The launcher env the lane sets: two host variables the guest must never
/// read on its own, and a scratch home so the run stays hermetic.
struct LaneEnv {
    home: std::path::PathBuf,
    scratch: std::path::PathBuf,
    record: std::path::PathBuf,
}

impl LaneEnv {
    fn new(tag: &str) -> Self {
        Self {
            home: unique_temp_dir(&format!("env-control-{tag}-home")),
            scratch: unique_temp_dir(&format!("env-control-{tag}-scratch")),
            record: unique_temp_dir(&format!("env-control-{tag}-record")).join("run.json"),
        }
    }

    /// The run's environment: the launcher's own host variables are named
    /// outright, so a guest that reads one of them read a variable the
    /// session never handed it.
    fn envs(&self) -> Vec<(String, String)> {
        let plain = |path: &Path| {
            path.to_str()
                .expect("a temp path that is plain UTF-8")
                .to_owned()
        };
        vec![
            ("HOME".to_owned(), plain(&self.home)),
            ("RINE_STATE_DIR".to_owned(), plain(&self.scratch)),
            ("RINE_RUN_RECORD".to_owned(), plain(&self.record)),
            ("RINE_HOST_ALLOWED".to_owned(), "visible-host".to_owned()),
            ("RINE_HOST_HIDDEN".to_owned(), "secret-host".to_owned()),
        ]
    }
}

/// Runs the fixture with the config text the lane spells, and hands back its
/// stdout text.
fn run_with_config(tag: &str, config: &str) -> String {
    let lane_dir = unique_temp_dir(&format!("env-control-{tag}-lane"));
    let config_path = lane_dir.join("lane.toml");
    std::fs::write(&config_path, config).expect("the named config file must be writable");
    let config_arg = config_path
        .to_str()
        .expect("a temp path that is plain UTF-8")
        .to_owned();

    let envs = LaneEnv::new(tag).envs();
    let env_refs: Vec<(&str, &str)> = envs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();

    let output = run_rine_with_env(
        &fixture("env_session_control"),
        &["--config", &config_arg],
        &env_refs,
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "the launcher kept its own environment and loaded the guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The seed a run names for the guest's environment, spelled the way the
/// section names it: one name the session also injects on the embedded lane,
/// and one the config section alone names.
fn config_with_environment() -> String {
    "[environment]\nRINE_GUEST_INJECTED = \"from-config\"\nRINE_CONFIG_OVERRIDE = \"from-config\"\n"
        .to_owned()
}

/// The x86 helper runtime also answers the environment lane, so its absence
/// fails the lane with a named diagnostic instead of skipping quietly.
fn require_x86_helper() {
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the guest-environment-control lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }
}

#[test]
fn a_config_environment_override_answers_the_guest_environment_apis() {
    require_x86_helper();

    let stdout = run_with_config("config-override", &config_with_environment());

    // The override landed before the exec seam, so the guest's own
    // environment APIs answer it, wide and narrow.
    for line in [
        "injected_a: from-config",
        "injected_w: from-config",
        "config_override: from-config",
        "block_injected: 1",
        // The host variables the launcher carries hide from a guest the
        // session never named, and the store's seeded Windows variable
        // still answers.
        "allowlisted_a: absent",
        "hidden_a: absent",
        "seed_os: Windows_NT",
        "block_allowlisted: 0",
        "block_hidden: 0",
    ] {
        assert!(
            stdout.contains(line),
            "the guest's environment view answers `{line}` of the run, stdout:\n{stdout}"
        );
    }
}

#[test]
fn a_run_with_no_environment_control_hides_the_launcher_host_variables() {
    require_x86_helper();

    // A session that names no environment control keeps the environment the
    // environment lanes answered before this track: the store's seeded
    // Windows variables and the config section's overrides, and no host
    // variable the launcher happens to carry.
    let stdout = run_with_config("default", "[dll]\nsearch_order = []\n");

    for line in [
        "injected_a: absent",
        "injected_w: absent",
        "config_override: absent",
        "allowlisted_a: absent",
        "hidden_a: absent",
        "seed_os: Windows_NT",
        "block_injected: 0",
        "block_allowlisted: 0",
        "block_hidden: 0",
    ] {
        assert!(
            stdout.contains(line),
            "an uncontrolled run keeps today's environment view, stdout:\n{stdout}"
        );
    }
}
