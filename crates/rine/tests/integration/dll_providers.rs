//! Issue #57: the config file can register its own DLL providers from `.so`
//! files, and those providers answer a guest's imported exports where the
//! built-in implementations would otherwise. The config file's
//! `dll.search_order` names the provider-backed DLLs whose slots bind from
//! the config-file providers ahead of the built-ins; a provider-backed DLL
//! the search order leaves unnamed extends the built-ins instead.
//!
//! The fixture provider library answers `kernel32.dll`'s `GetVersion` with a
//! packed version no built-in answers, and the `dll_provider` guest prints
//! the version its IAT slot hands it.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use super::common::{
    fixture, fixture_arch, run_rine_with_env, unique_temp_dir, workspace_root, x86_helper,
};

/// The word the `dll_provider` guest prints when the fixture provider answers
/// `GetVersion` — the packed `PROVIDER_VERSION` in the fixture provider crate
/// reaches the guest's IAT slot, and no built-in answers it.
const PROVIDER_ANSWER: &str = "provider";

/// The fixture provider `.so` this arch's launcher dlopens: the x64 launcher
/// loads its own-arch library, and the x86 helper loads the i686 build.
fn provider_library() -> PathBuf {
    let path = if fixture_arch() == "x86" {
        workspace_root().join("target/i686-unknown-linux-gnu/debug/libfixture_provider.so")
    } else {
        workspace_root().join("target/debug/libfixture_provider.so")
    };
    assert!(
        path.exists(),
        "fixture provider library not found: {}\nRun \
         `scripts/build-integration-prereqs.sh` to build fixtures.",
        path.display()
    );
    path
}

fn require_x86_helper() {
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 provider lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }
}

fn hermetic_envs<'a>(
    home: &'a Path,
    scratch: &'a Path,
    record: &'a Path,
) -> [(&'a str, &'a str); 3] {
    [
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
    ]
}

/// Stages a `--config` file that registers the fixture provider for
/// `kernel32.dll`, optionally naming that DLL in `search_order` to gate the
/// provider ahead of the built-ins.
fn stage_provider_config(dir: &Path, search_order_names_kernel32: bool) -> PathBuf {
    let so = provider_library();
    let so = so.to_str().expect("a temp path that is plain UTF-8");
    let body = if search_order_names_kernel32 {
        format!(
            "[dll]\nsearch_order = [\"kernel32.dll\"]\n\n[[dll.providers]]\nso = \"{so}\"\ndll_names = [\"kernel32.dll\"]\n"
        )
    } else {
        format!(
            "[dll]\nsearch_order = []\n\n[[dll.providers]]\nso = \"{so}\"\ndll_names = [\"kernel32.dll\"]\n"
        )
    };
    let path = dir.join("provider_config.toml");
    fs::write(&path, body).expect("the provider config is writable");
    path
}

fn run_guest_with_provider_config(
    guest: &Path,
    search_order_names_kernel32: bool,
) -> std::process::Output {
    let home = unique_temp_dir("provider-home");
    let scratch = unique_temp_dir("provider-scratch");
    let record = unique_temp_dir("provider-record").join("run.json");
    let config_dir = unique_temp_dir("provider-config");
    let config = stage_provider_config(&config_dir, search_order_names_kernel32);
    let config_arg = config.to_str().expect("a temp path that is plain UTF-8");

    run_rine_with_env(
        guest,
        &["--config", config_arg],
        &hermetic_envs(&home, &scratch, &record),
    )
}

#[test]
fn a_config_file_provider_answers_a_kernel32_slot_the_builtins_would_fill() {
    // `search_order` names the provider-backed DLL, so the config-file
    // provider registers ahead of the built-ins' kernel32 and wins the
    // `GetVersion` slot the built-in would otherwise fill.
    require_x86_helper();
    let guest = fixture("dll_provider");

    let output = run_guest_with_provider_config(&guest, true);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the provider-backed run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(PROVIDER_ANSWER),
        "the config-file provider must answer the guest's GetVersion slot, got: {stdout}"
    );
}

#[test]
fn a_provider_the_search_order_leaves_unnamed_keeps_the_builtins_ahead() {
    // A provider-backed DLL the search order leaves unnamed registers as an
    // extension of the built-ins: the run works, the guest keeps the
    // built-in kernel32 answer, and the provider never takes a slot.
    require_x86_helper();
    let guest = fixture("dll_provider");

    let output = run_guest_with_provider_config(&guest, false);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the unsearch-ordered provider run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !stdout.contains(PROVIDER_ANSWER),
        "a provider the search order leaves unnamed must not take the built-in's slot: {stdout}"
    );
}
