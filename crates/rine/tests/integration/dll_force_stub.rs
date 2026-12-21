//! Issue #61: a DLL named in the config file's `dll.force_stub` list
//! answers the default stub dispositions and is never supplied from disk.
//! The `dll_force_stub` guest's gdi32 import resolves to the registry's
//! fallback stub — its built-in gdi32 answer never appears — and the
//! disposition the config file's runtime section names answers the call.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use super::common::{fixture, run_rine_with_env, unique_temp_dir};

/// The code a run leaves with when the default `terminate` disposition
/// ends a call into a forced DLL: `128 + SIGABRT`, as the disposition
/// harness reads it.
const FAULT_ENDED_EXIT_CODE: i32 = 134;

/// Stages a `--config` file that either forces `gdi32.dll` or leaves it
/// to the built-ins, optionally naming the runtime section's disposition.
fn stage_force_stub_config(dir: &Path, force_gdi32: bool, disposition: Option<&str>) -> PathBuf {
    let mut body = String::new();
    if force_gdi32 {
        body.push_str("[dll]\nforce_stub = [\"gdi32.dll\"]\n");
    }
    if let Some(disposition) = disposition {
        body.push_str(&format!(
            "\n[runtime]\nstub_disposition = \"{disposition}\"\n"
        ));
    }
    let path = dir.join("force_stub_config.toml");
    fs::write(&path, body).expect("the force_stub config is writable");
    path
}

/// Stages one lane's `--config` file and hermetic env: every lane runs
/// against its own state, record, and HOME, and hands back the config
/// path plus its env pairs in both spellings a plain run and a captured
/// run need.
fn stage_lane(force_gdi32: bool, disposition: Option<&str>) -> (String, Vec<(String, String)>) {
    let home = unique_temp_dir("force-stub-home");
    let scratch = unique_temp_dir("force-stub-scratch");
    let record = unique_temp_dir("force-stub-record").join("run.json");
    let config_dir = unique_temp_dir("force-stub-config");
    let config = stage_force_stub_config(&config_dir, force_gdi32, disposition);
    let config_arg = config
        .to_str()
        .expect("a temp path that is plain UTF-8")
        .to_owned();
    let envs = vec![
        ("HOME".to_owned(), home.to_str().unwrap().to_owned()),
        (
            "RINE_STATE_DIR".to_owned(),
            scratch.to_str().unwrap().to_owned(),
        ),
        (
            "RINE_RUN_RECORD".to_owned(),
            record.to_str().unwrap().to_owned(),
        ),
    ];
    (config_arg, envs)
}

fn env_refs(envs: &[(String, String)]) -> Vec<(&str, &str)> {
    envs.iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

fn run_guest(guest: &Path, force_gdi32: bool, disposition: Option<&str>) -> Output {
    let (config_arg, envs) = stage_lane(force_gdi32, disposition);
    run_rine_with_env(guest, &["--config", &config_arg], &env_refs(&envs))
}

#[test]
fn an_unforced_gdi32_still_answers_its_builtin_slot() {
    // The control: with nothing forced, the guest keeps rine's built-in
    // gdi32 answer, a stock-object handle no disposition would hand it.
    let guest = fixture("dll_force_stub");
    let output = run_guest(&guest, false, None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the unforced run reaches its guest\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("stock_object_answered_nonzero: ok"),
        "the built-in gdi32 still answers its slot\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("gdi32_module_answered: ok") && stdout.contains("gdi32_proc_answered: ok"),
        "the control's load and runtime `GetProcAddress` answer the module registry too\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn a_forced_dll_leaves_by_the_default_stub_disposition() {
    // Forcing `gdi32.dll` puts its one imported export on the fallback
    // stub: the loader binds the slot, and the call ends the run through
    // the crash path with the `terminate` disposition — the built-in
    // answer never appears.
    let guest = fixture("dll_force_stub");
    let output = run_guest(&guest, true, None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(FAULT_ENDED_EXIT_CODE),
        "a call into the forced DLL terminates the run\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("stock_object_slot_bound: ok"),
        "the loader bound the forced DLL's import slot\nstdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("stock_object_answered"),
        "terminate never returns from the forced slot\nstdout:\n{stdout}"
    );
    assert!(
        stderr.is_empty(),
        "the forced run keeps stderr clean\nstderr:\n{stderr}"
    );
}

#[test]
fn a_forced_dll_return_zero_hands_the_guest_a_zero_and_keeps_the_run_working() {
    // The runtime section's disposition governs the forced DLL's call:
    // `return-zero` answers zero where the built-in gdi32 handed a
    // handle, and the run keeps working after it.
    let guest = fixture("dll_force_stub");
    let output = run_guest(&guest, true, Some("return-zero"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "return-zero lets the forced run end on the guest's own terms\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("stock_object_answered_zero: ok"),
        "the forced slot answered zero where the built-in answered a handle\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("run_survives_after_stubbed_call: ok"),
        "a later unforced API still answers after the forced call\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    // AC5 through the runtime's own load: the forced DLL answers the
    // module registry, never a PE file, and its export address comes
    // from the plugin image's registry, whose forced DLL lane answers
    // the fallback stub.
    assert!(
        stdout.contains("gdi32_module_answered: ok") && stdout.contains("gdi32_proc_answered: ok"),
        "a load of the forced DLL answers the module registry, not a file\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.is_empty(),
        "return-zero on a forced DLL keeps stderr clean\nstderr:\n{stderr}"
    );
}

#[test]
fn a_forced_dll_raise_faults_the_chain_naming_the_forced_slot() {
    // The third disposition answers a forced call too: `raise` synthesizes
    // the fault and walks the chain, and the fault record names the forced
    // DLL and export the lookup short-circuited to the fallback stub.
    use super::disposition::{fault_events, run_captured};

    let (config_arg, envs) = stage_lane(true, Some("raise"));
    let capture = run_captured(
        "dll_force_stub",
        &["--config", &config_arg],
        &env_refs(&envs),
    );
    assert_eq!(
        capture.exit_code,
        Some(FAULT_ENDED_EXIT_CODE),
        "the raise disposition leaves the forced run through the exit-code stage\nstdout:\n{}\nstderr:\n{}",
        capture.stdout_text,
        capture.stderr_text
    );
    assert!(
        capture.stdout_text.contains("stock_object_slot_bound: ok"),
        "the loader bound the forced DLL's import slot\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        !capture.stdout_text.contains("stock_object_answered"),
        "raise never returns from the forced slot\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "raise on a forced DLL keeps stderr clean\nstderr:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for the forced call, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        (record.dll.as_deref(), record.function.as_deref()),
        (Some("gdi32.dll"), Some("GetStockObject")),
        "the fault record names the forced DLL and the forced export the lookup stubbed"
    );
    assert_eq!(
        record.maturity.as_deref(),
        Some("unimplemented"),
        "the record names the registry's maturity tag for the slot"
    );
}
