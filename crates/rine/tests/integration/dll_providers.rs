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
//!
//! The issue #60 lane: an ABI v2 provider's `role: CallThrough` entries
//! wrap one export while the DLL's own implementation still answers, the
//! `spy_provider` guest printing the supplier's answer behind the spy and
//! the spy's own log naming the arguments it watched.
//!
//! The issue #63 lane: a hooked export — an override entry, a spy — rides
//! the recording wrapper issues #34 and #35 register for built-in exports,
//! so the dev socket sees the same `ApiCall` event for it. The event's
//! maturity tag names the hook lane.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use rine_channel::DevEvent;

use super::common::{
    api_calls, fixture, fixture_arch, run_captured_with_env, run_rine_with_env, unique_temp_dir,
    workspace_root, x86_helper,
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

// The issue #60 lane: an ABI v2 provider's `role: CallThrough` entry
// wraps one export of a DLL while that DLL's own implementation still
// answers through the original-function slot the entry carries. The spy
// provider observes one more export through the built-in's copy, and the
// guest's answers prove observation without replacement.

/// The marker the `spy_provider` guest prints when its `GetVersion` slot
// — wrapped by a call-through entry — hands it the v1 fixture provider's
// `PROVIDER_VERSION`, the value only the DLL's own supplier implementation
// produces.
const SPY_ORIGINAL_ANSWER: &str = "spy-original";

/// The marker the guest prints for its untouched `GetCurrentProcessId`
/// import: the spies touch only the slots their entries name.
const SPY_GUEST_PID_ANSWER: &str = "pid";

/// The marker the guest prints after `Sleep`, the argument-carrying
/// export the second call-through entry wraps ahead of the built-ins.
const SLEPT_ANSWER: &str = "slept";

/// The fixture spy provider `.so` this arch's launcher dlopens.
fn spy_provider_library() -> PathBuf {
    let path = if fixture_arch() == "x86" {
        workspace_root().join("target/i686-unknown-linux-gnu/debug/libfixture_spy_provider.so")
    } else {
        workspace_root().join("target/debug/libfixture_spy_provider.so")
    };
    assert!(
        path.exists(),
        "fixture spy provider library not found: {}\nRun \
         `scripts/build-integration-prereqs.sh` to build fixtures.",
        path.display()
    );
    path
}

/// Stages a `--config` file that stacks the v1 fixture provider and the
/// call-through spy provider behind the built-ins for `kernel32.dll`: the
/// v1 provider's `GetVersion` is the first-resolved winner the spy
/// tail-calls, and the built-ins supply `Sleep` behind the second spy.
fn stage_spy_provider_config(dir: &Path) -> PathBuf {
    let v1_so = provider_library();
    let v1_so = v1_so.to_str().expect("a temp path that is plain UTF-8");
    let spy_so = spy_provider_library();
    let spy_so = spy_so.to_str().expect("a temp path that is plain UTF-8");
    let body = format!(
        "[dll]\nsearch_order = [\"kernel32.dll\"]\n\n[[dll.providers]]\nso = \"{v1_so}\"\ndll_names = [\"kernel32.dll\"]\n\n[[dll.providers]]\nso = \"{spy_so}\"\ndll_names = [\"kernel32.dll\"]\n"
    );
    let path = dir.join("spy_provider_config.toml");
    fs::write(&path, body).expect("the spy provider config is writable");
    path
}

#[test]
fn a_call_through_spy_watches_one_export_and_hands_the_guest_the_dlls_own_answer() {
    // The guest's `GetVersion` answers the v1 provider's packed version —
    // the value only the real implementation produces — while its
    // untouched import keeps the built-in's answer. The spy's own log
    // names the argument it watched reach the built-in `Sleep` and the
    // version the original handed back.
    require_x86_helper();
    let guest = fixture("spy_provider");

    let home = unique_temp_dir("spy-home");
    let scratch = unique_temp_dir("spy-scratch");
    let record = unique_temp_dir("spy-record").join("run.json");
    let observe = unique_temp_dir("spy-observe").join("calls.txt");
    let config_dir = unique_temp_dir("spy-config");
    let config = stage_spy_provider_config(&config_dir);
    let config_arg = config.to_str().expect("a temp path that is plain UTF-8");
    let observe_arg = observe.to_str().expect("a temp path that is plain UTF-8");

    let base_envs = hermetic_envs(&home, &scratch, &record);
    let mut envs = base_envs.to_vec();
    envs.push(("RINE_SPY_OBSERVE", observe_arg));

    let output = run_rine_with_env(&guest, &["--config", config_arg], &envs);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the spy-backed run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(SPY_ORIGINAL_ANSWER),
        "the spy must tail-call the DLL's own implementation and hand the guest its answer, got: {stdout}"
    );
    for marker in [SPY_GUEST_PID_ANSWER, SLEPT_ANSWER] {
        assert!(
            stdout.contains(marker),
            "the spy must leave the DLL's remaining exports to their supplier (missing {marker}), got: {stdout}"
        );
    }

    let observations = fs::read_to_string(&observe)
        .expect("the spy provider must write its observation log when the run names one");
    assert!(
        observations.contains("get-version original=present answer=0x12223322"),
        "the spy's original slot must hold the v1 provider's export, and its answer \
         crosses the spy untouched, got: {observations}"
    );
    assert!(
        observations.contains("sleep original=present ms=7"),
        "the second spy must see the guest's argument and wrap the built-in's export \
         beside the v1 provider, got: {observations}"
    );
}

#[test]
fn the_spy_lane_absent_keeps_the_guest_on_the_builtin_version() {
    // An unconfigured run binds the same guest's imports to the built-ins:
    // the spy's slots belong to the configured providers alone.
    require_x86_helper();
    let guest = fixture("spy_provider");

    let home = unique_temp_dir("spy-home");
    let scratch = unique_temp_dir("spy-scratch");
    let record = unique_temp_dir("spy-record").join("run.json");
    let output = run_rine_with_env(&guest, &[], &hermetic_envs(&home, &scratch, &record));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the unconfigured spy-guest run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("other-version"),
        "without the configured providers the guest keeps the built-in's version, got: {stdout}"
    );
    for marker in [SPY_GUEST_PID_ANSWER, SLEPT_ANSWER] {
        assert!(
            stdout.contains(marker),
            "the built-ins fill the untouched lanes without the provider config (missing {marker}), got: {stdout}"
        );
    }
}

// The issue #62 lane: a provider the launcher never opened — one the run's
// plugin directory carries under a name the launcher's provider specs do not
// read — registers on a runtime lookup the guest triggers, after the exe and
// a module DLL already bound their imports. The re-patch pass rewrites the
// slots of both bound images.

/// The guest's line while its imported `GetVersion` answers the launcher's
/// own answers: the flip the late provider causes has not run.
const BEFORE_FLIP: &str = "version-slot bound";
/// The same slot answering the override entry the late provider registered
/// mid-run.
const AFTER_FLIP: &str = "version-slot late";
/// The mapped module DLL's line before any late provider registers: the
/// loader bound that image's own slot its answer.
const MODULE_BOUND: &str = "module-version bound";
/// The module's line once the re-patch pass rewrote its slot: an image
/// already mapped when the provider registered answers that provider.
const MODULE_LATE: &str = "module-version late";

/// The four guest lines in the order the run prints them: both bound
/// answers first, then the late provider owning both images' slots.
const GUEST_SEQUENCE: [&str; 4] = [BEFORE_FLIP, MODULE_BOUND, AFTER_FLIP, MODULE_LATE];

/// Stages this arch's plugin directory: every runtime plugin `.so` the
/// launcher's specs open, and, with `stage_the_late_provider`, the fixture
/// override provider under a plugin name no spec reads. The kernel32
/// plugin's sibling scan registers that one when its DLL registry first
/// answers a runtime lookup — a bind the launcher's load-time pass never
/// sees (issue #62). Without it the run has the same plugin directory, and
/// nothing to register late.
fn stage_plugin_dir(stage_the_late_provider: bool) -> PathBuf {
    let (prefix, runtime_dir) = if fixture_arch() == "x86" {
        (
            "librine32_",
            workspace_root().join("target/i686-unknown-linux-gnu/debug"),
        )
    } else {
        ("librine64_", workspace_root().join("target/debug"))
    };

    let dir = unique_temp_dir("late-provider-plugins");
    let mut staged = 0;
    for entry in fs::read_dir(&runtime_dir)
        .unwrap_or_else(|e| panic!("read plugin dir {}: {e}", runtime_dir.display()))
    {
        let file = entry.expect("a plugin dir entry").path();
        let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(prefix) || !name.ends_with(".so") {
            continue;
        }
        fs::copy(&file, dir.join(name)).expect("staging a runtime plugin");
        staged += 1;
    }
    assert!(
        staged > 0,
        "no runtime plugin libraries to stage from {}",
        runtime_dir.display()
    );

    if stage_the_late_provider {
        let late = override_provider_library();
        // The name the plugin's sibling scan registers under: the stem
        // names the DLL the provider library answers, and the guest loads
        // that name to open the provider.
        fs::copy(&late, dir.join(format!("{prefix}late_provider.so")))
            .expect("staging the late provider");
    }
    dir
}

#[test]
fn a_provider_registered_after_the_bind_repatches_the_bound_import_table() {
    // Two images bound before the provider registered answer the override
    // after the re-patch pass: the exe the launcher resolved, and a module
    // DLL an earlier `LoadLibrary` mapped (issue #62).
    require_x86_helper();
    let guest = fixture("iat_repatch");

    let plugins = stage_plugin_dir(true);
    let plugin_dir = plugins.to_str().expect("a temp path that is plain UTF-8");
    let home = unique_temp_dir("repatch-home");
    let scratch = unique_temp_dir("repatch-scratch");
    let record = unique_temp_dir("repatch-record").join("run.json");
    let mut envs = hermetic_envs(&home, &scratch, &record).to_vec();
    envs.push(("RINE_PLUGIN_DIR", plugin_dir));

    let output = run_rine_with_env(&guest, &[], &envs);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the late-provider run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !stdout.contains("late-provider-not-staged")
            && !stdout.contains("module-load-failed")
            && !stdout.contains("module-export-missing"),
        "the provider load and the module load must both reach their exports, got: {stdout}"
    );
    let mut position = 0;
    for line in GUEST_SEQUENCE {
        let found = stdout[position..]
            .find(line)
            .unwrap_or_else(|| panic!("the guest's own output must name {line}, got: {stdout}"));
        position += found + line.len();
    }
}

#[test]
fn the_same_guest_keeps_its_bound_answers_without_a_late_provider() {
    // The same plugin directory, staged without the provider no spec reads:
    // the guest's first slot keeps the launcher's answer, the module load
    // registers nothing beside it, and the re-patch pass leaves every slot
    // the launch-time pass bound.
    require_x86_helper();
    let guest = fixture("iat_repatch");

    let plugins = stage_plugin_dir(false);
    let plugin_dir = plugins.to_str().expect("a temp path that is plain UTF-8");
    let home = unique_temp_dir("repatch-baseline-home");
    let scratch = unique_temp_dir("repatch-baseline-scratch");
    let record = unique_temp_dir("repatch-baseline-record").join("run.json");
    let mut envs = hermetic_envs(&home, &scratch, &record).to_vec();
    envs.push(("RINE_PLUGIN_DIR", plugin_dir));

    let output = run_rine_with_env(&guest, &[], &envs);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the providerless run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !stdout.contains(AFTER_FLIP) && !stdout.contains(MODULE_LATE),
        "no provider registered after the bind, so no bound slot flips: {stdout}"
    );
    // The guest still reached its module and read both slots twice: every
    // answer the loader's own bind handed the images is still there.
    const PROVIDERLESS_SEQUENCE: [&str; 5] = [
        BEFORE_FLIP,
        MODULE_BOUND,
        "late-provider-not-staged",
        BEFORE_FLIP,
        MODULE_BOUND,
    ];
    let mut position = 0;
    for line in PROVIDERLESS_SEQUENCE {
        let found = stdout[position..]
            .find(line)
            .unwrap_or_else(|| panic!("the guest's own output must name {line}, got: {stdout}"));
        position += found + line.len();
    }
}

// The issue #63 lane: hooked exports ride the recording wrapper. A guest
// call to an overridden or spied export lands the same `ApiCall` event on
// the dev socket, carrying the export's name, scalar slots, and return
// value. The maturity tag names the hook lane, beside the implemented,
// partial, and stubbed tags the built-in lanes already carry.

/// The packed version the fixture override provider answers its named
/// override entry with: the event's widened return slot.
const OVERRIDE_VERSION_EVENT: u64 = 0x2132_2221;

/// The sentinel pid the fixture override provider answers its ordinal-keyed
/// entry with (issue #59's number lane): the event's widened return slot.
const OVERRIDE_PID_EVENT: u64 = 0x1234_5678;

/// The v1 fixture provider's `PROVIDER_VERSION`, widened through the spy
/// wrapper's return slot.
const PROVIDER_VERSION_EVENT: u64 = 0x1222_3322;

/// The `maturity` tag of one `ApiCall` event, for filtering events to a
/// hook lane.
fn maturity_of(event: &DevEvent) -> &str {
    let DevEvent::ApiCall { maturity, .. } = event else {
        unreachable!("api_calls filters ApiCall events")
    };
    maturity
}

/// The full shape one filtered `ApiCall` event carries: maturity tag, the
/// run's scalar slots, and the widened return slot.
fn event_shape(event: &DevEvent) -> (&str, &[u64], Option<u64>) {
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    (maturity.as_str(), args, *retval)
}

#[test]
fn an_overridden_entry_call_lands_its_api_call_event_on_the_socket() {
    // Every override entry — named and ordinal-keyed — registers its
    // recording wrapper across the hook lane, so the guest's calls record
    // `ApiCall` events naming the export and the lane, beside the events
    // the untouched built-in exports record for their own calls.
    require_x86_helper();
    let config_dir = unique_temp_dir("override-socket-config");
    // One provider, unstacked beside no v1 one, with `kernel32.dll` named
    // in the search order so the override provider registers its slots
    // ahead of the built-ins.
    let config = stage_override_provider_config(&config_dir, false, true);
    let config_arg = config.to_str().expect("a temp path that is plain UTF-8");
    let home = unique_temp_dir("override-socket-home");
    let scratch = unique_temp_dir("override-socket-scratch");
    let record = unique_temp_dir("override-socket-record").join("run.json");

    let capture = run_captured_with_env(
        "override_provider",
        &["--config", config_arg],
        &hermetic_envs(&home, &scratch, &record),
    );
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded override run must reach its guest, stdout:\n{}",
        capture.stdout_text
    );
    for marker in [
        OVERRIDE_ANSWER,
        BUILTIN_SLOT_ANSWER,
        NAMED_PID,
        ORD61_SLOT,
        GPA61_SLOT,
        FORWARD_SLOT,
    ] {
        assert!(
            capture.stdout_text.contains(marker),
            "the wrapper must leave the guest its override answers (missing {marker}), got: {}",
            capture.stdout_text
        );
    }

    // The named override lane records its export, not the built-in it
    // replaces: the guest's `GetVersion` import and the forwarder chain
    // naming that export both land on the wrapped entry.
    let version = api_calls(&capture.events, "kernel32.dll", "GetVersion");
    assert_eq!(
        version.len(),
        2,
        "exactly the two wrapped override calls, no other wrapper recording \
         the export behind them"
    );
    let version_overrides: Vec<_> = version
        .iter()
        .filter(|event| maturity_of(event) == "override")
        .collect();
    assert_eq!(
        version_overrides.len(),
        2,
        "one event for the named import and one for the forwarder chain, \
         the built-in keeping no GetVersion slot here"
    );
    for &event in &version_overrides {
        let (maturity, args, retval) = event_shape(event);
        assert_eq!(maturity, "override", "the tag names the override lane");
        assert!(args.is_empty(), "GetVersion takes no scalar slots");
        assert_eq!(
            retval,
            Some(OVERRIDE_VERSION_EVENT),
            "the override's answer widens into the event's return slot"
        );
    }

    // The ordinal-keyed lane beside it: the guest's import-table number and
    // `GetProcAddress`' MAKEINTRESOURCE argument both call the wrapped
    // entry, which names its export in the event, while the built-in's own
    // wrapped answers stay tagged `implemented`.
    let pids = api_calls(&capture.events, "kernel32.dll", "GetCurrentProcessId");
    assert_eq!(
        pids.len(),
        4,
        "exactly the two wrapped ordinal-lane calls and the two untouched \
         built-in calls, none recorded twice"
    );
    let pid_overrides: Vec<_> = pids
        .iter()
        .filter(|event| maturity_of(event) == "override")
        .collect();
    let pid_builtins: Vec<_> = pids
        .iter()
        .filter(|event| maturity_of(event) == "implemented")
        .collect();
    assert_eq!(
        pid_overrides.len(),
        2,
        "one event for the ordinal import and one for the `GetProcAddress` call"
    );
    assert_eq!(
        pid_builtins.len(),
        2,
        "the guest's two untouched built-in calls still record"
    );
    for &event in &pid_overrides {
        let (_, args, retval) = event_shape(event);
        assert!(
            args.is_empty(),
            "the ordinal override answers a no-argument export"
        );
        assert_eq!(
            retval,
            Some(OVERRIDE_PID_EVENT),
            "the ordinal lane names its export and carries its answer to the socket"
        );
    }
}

#[test]
fn a_call_through_a_spy_records_exactly_one_api_call_event_per_lane() {
    // The `GetVersion` spy entry rides the wrapper over its spy: the wrapper
    // records one event and the tail-called v1 provider stays bare. The
    // `Sleep` spy stays bare under its tail call: the built-in's own
    // wrapper under the spy records the one event, carrying the built-in's
    // own maturity tag for the arch the run rides.
    require_x86_helper();
    let config_dir = unique_temp_dir("spy-socket-config");
    let config = stage_spy_provider_config(&config_dir);
    let config_arg = config.to_str().expect("a temp path that is plain UTF-8");
    let home = unique_temp_dir("spy-socket-home");
    let scratch = unique_temp_dir("spy-socket-scratch");
    let record = unique_temp_dir("spy-socket-record").join("run.json");

    let capture = run_captured_with_env(
        "spy_provider",
        &["--config", config_arg],
        &hermetic_envs(&home, &scratch, &record),
    );
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded spy run must reach its guest, stdout:\n{}",
        capture.stdout_text
    );
    for marker in [SPY_ORIGINAL_ANSWER, SPY_GUEST_PID_ANSWER, SLEPT_ANSWER] {
        assert!(
            capture.stdout_text.contains(marker),
            "the wrapper must leave the spy answers untouched (missing {marker}), got: {}",
            capture.stdout_text
        );
    }

    // The wrapper over the spy: one event, named for the wrapped export,
    // tagged for the spy lane, carrying the tail-called provider's answer.
    let version = api_calls(&capture.events, "kernel32.dll", "GetVersion");
    assert_eq!(
        version.len(),
        1,
        "exactly one event, the wrapper over the spy recording once and the \
         tail-called provider staying bare"
    );
    for &event in &version {
        let (maturity, args, retval) = event_shape(event);
        assert_eq!(maturity, "spy", "the tag names the call-through lane");
        assert!(args.is_empty(), "GetVersion takes no scalar slots");
        assert_eq!(
            retval,
            Some(PROVIDER_VERSION_EVENT),
            "the DLL's own answer crosses the wrapper into the event"
        );
    }

    // The wrapper under the spy's tail call: the built-in's own recording
    // wrapper hands the one event, with its usual maturity tag.
    let sleeps = api_calls(&capture.events, "kernel32.dll", "Sleep");
    assert_eq!(
        sleeps.len(),
        1,
        "exactly one event, the bare spy recording nothing and the built-in's \
         wrapper under the tail call recording once"
    );
    // The built-in's own tag, not a fixture tag: the x64 `Sleep` answers
    // `implemented` and the 32-bit `Sleep` stays at `partial` until the
    // thread-seam work of issue #112 promotes it, so the expected tag
    // follows the arch whose fixtures the suite rides.
    let expected_tag = if fixture_arch() == "x86" {
        "partial"
    } else {
        "implemented"
    };
    for &event in &sleeps {
        let (maturity, args, retval) = event_shape(event);
        assert_eq!(
            maturity, expected_tag,
            "the wrapper under the tail call keeps the DLL's own tag"
        );
        assert_eq!(
            args,
            &[7],
            "the guest's argument reaches the wrapper as a slot"
        );
        assert!(retval.is_none(), "Sleep returns void");
    }
}
