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
//!
//! The issue #58 lane at the end of this file: an ABI v2 provider's
//! `role: Override` entry wins one named export ahead of every provider,
//! the `override_provider` guest telling the override answer from the
//! built-in answer for its other import.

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

// The issue #58 lane: an ABI v2 provider carries `role: Override` entries,
// and one such entry wins one named export of a DLL another provider
// supplies — binding exactly like the export it replaces while the DLL's
// remaining exports keep their suppliers.

/// The packed `OVERRIDE_VERSION` in the fixture override provider crate:
/// the guest's `GetVersion` slot binds to the override entry, and neither
/// the built-ins nor the v1 fixture provider answer this version.
const OVERRIDE_ANSWER: &str = "override";

/// What the guest prints for kernel32's other import: its answer reaches
/// the guest from the built-in plugin, the override never touching it.
const BUILTIN_SLOT_ANSWER: &str = "pid";

/// The fixture override provider `.so` this arch's launcher dlopens: the
/// x64 launcher loads its own-arch library, and the x86 helper loads the
/// i686 build.
fn override_provider_library() -> PathBuf {
    let path = if fixture_arch() == "x86" {
        workspace_root().join("target/i686-unknown-linux-gnu/debug/libfixture_override_provider.so")
    } else {
        workspace_root().join("target/debug/libfixture_override_provider.so")
    };
    assert!(
        path.exists(),
        "fixture override provider library not found: {}\nRun \
         `scripts/build-integration-prereqs.sh` to build fixtures.",
        path.display()
    );
    path
}

/// Stages a `--config` file registering the v2 override provider for
/// `kernel32.dll` — in the search order or, with `names_dll_in_search_order`
/// false, leaving the DLL out of the search order so the built-ins fill
/// common slots — and optionally the v1 fixture provider stacked beside it:
/// one run loads an ABI v1 provider beside the v2 one, the provider's own
/// `GetVersion` losing to the override.
fn stage_override_provider_config(
    dir: &Path,
    stacks_the_v1_provider: bool,
    names_dll_in_search_order: bool,
) -> PathBuf {
    let so = override_provider_library();
    let so = so.to_str().expect("a temp path that is plain UTF-8");
    let search_order = if names_dll_in_search_order {
        "[dll]\nsearch_order = [\"kernel32.dll\"]\n\n"
    } else {
        ""
    };
    let body = if stacks_the_v1_provider {
        let v1_so = provider_library();
        let v1_so = v1_so.to_str().expect("a temp path that is plain UTF-8");
        format!(
            "{search_order}[[dll.providers]]\nso = \"{v1_so}\"\ndll_names = [\"kernel32.dll\"]\n\n[[dll.providers]]\nso = \"{so}\"\ndll_names = [\"kernel32.dll\"]\n"
        )
    } else {
        format!("{search_order}[[dll.providers]]\nso = \"{so}\"\ndll_names = [\"kernel32.dll\"]\n")
    };
    let path = dir.join("override_provider_config.toml");
    fs::write(&path, body).expect("the override provider config is writable");
    path
}

fn run_guest_with_override_config(
    guest: &Path,
    stacks_the_v1_provider: bool,
    names_dll_in_search_order: bool,
) -> std::process::Output {
    let home = unique_temp_dir("override-home");
    let scratch = unique_temp_dir("override-scratch");
    let record = unique_temp_dir("override-record").join("run.json");
    let config_dir = unique_temp_dir("override-config");
    let config = stage_override_provider_config(
        &config_dir,
        stacks_the_v1_provider,
        names_dll_in_search_order,
    );
    let config_arg = config.to_str().expect("a temp path that is plain UTF-8");

    run_rine_with_env(
        guest,
        &["--config", config_arg],
        &hermetic_envs(&home, &scratch, &record),
    )
}

#[test]
fn a_v2_provider_override_answers_the_guests_named_import_through_the_bound_iat() {
    // One `role: Override` entry in a provider `.so`, read from the config
    // file, answers the guest's `GetVersion` import through its bound IAT;
    // the DLL's remaining exports answer from their original supplier, the
    // built-in kernel32 plugin.
    require_x86_helper();
    let guest = fixture("override_provider");

    let output = run_guest_with_override_config(&guest, false, true);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the override-backed run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(OVERRIDE_ANSWER),
        "the override entry must answer the guest's GetVersion slot, got: {stdout}"
    );
    assert!(
        stdout.contains(BUILTIN_SLOT_ANSWER),
        "the override must leave the DLL's remaining exports to their supplier, got: {stdout}"
    );
}

#[test]
fn the_v2_override_wins_the_slot_a_v1_provider_also_supplies() {
    // The ABI v1 fixture provider loads unchanged beside the v2 one, and it
    // still takes `GetVersion` from behind the built-ins — the override
    // entry simply beats the DLL's own export, stacking order aside
    // (issue #58's precedence rule).
    require_x86_helper();
    let guest = fixture("override_provider");

    let output = run_guest_with_override_config(&guest, true, true);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the beside-a-v1-provider run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(OVERRIDE_ANSWER),
        "the override entry must win the slot the v1 provider takes, got: {stdout}"
    );
    assert!(
        stdout.contains(BUILTIN_SLOT_ANSWER),
        "the v1 provider beside the v2 one leaves the remaining exports alone, got: {stdout}"
    );
}

#[test]
fn an_override_entry_takes_its_slot_when_search_order_leaves_the_dll_unnamed() {
    // The #57 search_order gate decides which supplier fills a common slot;
    // the #58 precedence rule says an override entry wins its slot
    // regardless of registration order. A run whose search order leaves
    // `kernel32.dll` unnamed still binds the guest's overridden import to
    // the provider's override entry, and the built-ins fill the rest.
    require_x86_helper();
    let guest = fixture("override_provider");

    let output = run_guest_with_override_config(&guest, false, false);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the ungated override run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(OVERRIDE_ANSWER),
        "an override entry must win its slot ahead of the built-ins, got: {stdout}"
    );
    assert!(
        stdout.contains(BUILTIN_SLOT_ANSWER),
        "the built-ins keep the slots the search order leaves unnamed, got: {stdout}"
    );
}

// The issue #59 lane: the ordinal-keyed entry rides the same override the
// named import lands on, through the import table's number and through
// `GetProcAddress`' MAKEINTRESOURCE argument; the forward chain that names
// an overridden export lands on that override too, at the real module.

/// The guest marker for an ordinal import bound by the import table's
/// number: kernel32 ordinal 61, the pair number the built-in declares for
/// `GetCurrentProcessId`, overridden by the v2 provider's ordinal-keyed
/// entry. The fixture def agrees on the number, the way issue #21 pinned.
const ORD61_SLOT: &str = "ord61-slot";
/// The guest marker for `GetProcAddress` answering MAKEINTRESOURCE(61) with
/// the same override address.
const GPA61_SLOT: &str = "gpa61-slot";
/// The guest marker for the hand-built forwarder's `ForwardVersion`, a
/// forward to the overridden `GetVersion`: the chain lands on the override,
/// the real module behind the forwarded export wins the bind.
const FORWARD_SLOT: &str = "forward-version-slot";
/// The guest marker for the built-in `GetCurrentProcessId` import: the
/// ordinal-keyed override never touches the name lane it shares its number
/// with.
const NAMED_PID: &str = "named-pid";

/// The same markers with `passthru` where the built-in's own pair answers:
/// an unconfigured run binds every one of these lanes to the built-ins.
const BUILTIN_LANES: [&str; 4] = [
    "ord61-passthru",
    "gpa61-passthru",
    "forward-version-passthru",
    NAMED_PID,
];

#[test]
fn an_ordinal_keyed_override_entry_answers_the_guests_ordinal_import() {
    // The override-backed run binds the guest's ordinal import and
    // MAKEINTRESOURCE lookup to the ordinal-keyed override entry, and the
    // forward chain to the named override behind the forwarded export.
    require_x86_helper();
    let guest = fixture("override_provider");

    let output = run_guest_with_override_config(&guest, false, true);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the ordinal-override-backed run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for marker in [
        ORD61_SLOT,
        GPA61_SLOT,
        FORWARD_SLOT,
        NAMED_PID,
        OVERRIDE_ANSWER,
    ] {
        assert!(
            stdout.contains(marker),
            "the override entries must answer the ordinal, MAKEINTRESOURCE and \
             forwarded-export lanes (missing {marker}), got: {stdout}"
        );
    }
    assert!(
        !stdout.contains("passthru"),
        "no ordinal lane may answer from the built-ins beside the provider, got: {stdout}"
    );
}

#[test]
fn the_override_guest_keeps_builtin_answers_without_the_provider_config() {
    // Unconfigured runs bind the same guest's imports to the built-in
    // answers: every override lane, named or keyed by number, exists only
    // where a run configures the provider.
    require_x86_helper();
    let guest = fixture("override_provider");

    let home = unique_temp_dir("override-home");
    let scratch = unique_temp_dir("override-scratch");
    let record = unique_temp_dir("override-record").join("run.json");
    let output = run_rine_with_env(&guest, &[], &hermetic_envs(&home, &scratch, &record));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the unconfigured override-guest run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("builtin-version"),
        "without the configured provider the guest keeps the built-in answer, got: {stdout}"
    );
    for marker in BUILTIN_LANES {
        assert!(
            stdout.contains(marker),
            "the built-ins keep the ordinal lanes without the configured provider (missing {marker}), got: {stdout}"
        );
    }
    assert!(stdout.contains(BUILTIN_SLOT_ANSWER));
}
