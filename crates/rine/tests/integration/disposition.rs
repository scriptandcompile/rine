//! Issue #32: a call into the registry's fallback stub obeys the
//! disposition the config file's runtime section names — `terminate` by
//! default, `return-zero` hands the guest a zero and keeps the run
//! working, `raise` walks the chain with a fault record naming the slot.

use std::fs;
use std::path::Path;
use std::time::Duration;

use rine_channel::DevEvent;

use super::common::{
    fixture, run_rine, run_rine_with_env, unique_temp_dir, wake_the_dev_socket_reader,
};

/// The code a run leaves with when a fallback stub ends it: `128 +
/// SIGABRT`, whether the abort itself raises the signal (`terminate`) or
/// the synthesized fault names the chain (`raise`).
const FAULT_ENDED_EXIT_CODE: i32 = 134;

/// Stages a run's per-run config under `home`, naming one disposition.
/// The app state directory is the run's own: the x86 lane dispatches to
/// the i686 helper, whose hash of the guest path differs from this test
/// binary's (`app_hash` is not bitness-neutral), so the harness never
/// computes it. A pre-run under the default `terminate` creates the
/// directory under exactly the name the lane itself reads, and the
/// config lands there for the run the test asserts on.
fn stage_runtime_config(home: &Path, disposition: &str) {
    run_rine_with_env(
        &fixture("stub_disposition"),
        &[],
        &[("HOME", home.to_str().unwrap())],
    );
    let apps = home.join(".rine").join("apps");
    let app_dir = fs::read_dir(&apps)
        .unwrap_or_else(|source| panic!("the pre-run left {}: {source}", apps.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("stub_disposition-"))
        })
        .expect("the pre-run created the fixture's app state directory");
    fs::write(
        app_dir.join("config.toml"),
        format!("[runtime]\nstub_disposition = \"{disposition}\"\n"),
    )
    .expect("the per-run config file is writable");
}

/// Runs the disposition fixture beside a bound dev socket and collects the
/// events and streams the run leaves behind.
pub(crate) struct Capture {
    pub(crate) exit_code: Option<i32>,
    pub(crate) stdout_text: String,
    pub(crate) stderr_text: String,
    pub(crate) events: Vec<DevEvent>,
}

/// Runs the named fixture with the given rine args and env, streaming its
/// dev events. Shared by the disposition lanes here and the forced-DLL
/// `raise` lane in `dll_force_stub` (issue #61).
pub(crate) fn run_captured(fixture_name: &str, args: &[&str], envs: &[(&str, &str)]) -> Capture {
    let socket_dir = unique_temp_dir("stub-disposition-socket");
    let socket = socket_dir.join("dev.sock");
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("dev socket connection");
            receiver
                .into_stream()
                .filter_map(|event| event.ok())
                .collect::<Vec<_>>()
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut all_envs: Vec<(&str, &str)> = envs.to_vec();
    all_envs.push(("RINE_DEV_SOCKET", socket.to_str().unwrap()));
    // The fixture's stdout is a block-buffered pipe. The `raise` and
    // `terminate` lanes leave the run through rine's exit-code stage, not
    // the CRT's exit, so the fixture flushes before calling through the
    // fallback slot; this harness reads what survives.
    let output = run_rine_with_env(&fixture(fixture_name), args, &all_envs);
    wake_the_dev_socket_reader(&socket);
    let events = receiver.join().expect("the dev socket reader");
    Capture {
        exit_code: output.status.code(),
        stdout_text: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr_text: String::from_utf8_lossy(&output.stderr).into_owned(),
        events,
    }
}

pub(crate) fn fault_events(events: &[DevEvent]) -> Vec<&rine_types::fault_record::FaultRecord> {
    events
        .iter()
        .filter_map(|event| match event {
            DevEvent::FaultRecord { record } => Some(record),
            _ => None,
        })
        .collect()
}

#[test]
fn a_stubbed_call_terminates_by_default() {
    // No config file: `terminate` is the default, and the abort leaves
    // through the crash path it always had — but no stderr line announces
    // the stub anymore (issue #32).
    let output = run_rine(&fixture("stub_disposition"), &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(FAULT_ENDED_EXIT_CODE),
        "the terminating abort still exits 128 + SIGABRT\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("broken_slot_bound: ok") && stdout.contains("calling_broken_helper: ok"),
        "the loader bound the fallback slot before the entry\nstdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("broken_helper_returned"),
        "terminate never returns to the guest\nstdout:\n{stdout}"
    );
    assert!(
        stderr.is_empty(),
        "no disposition dirties stderr by default\nstderr:\n{stderr}"
    );
}

#[test]
fn return_zero_hands_the_guest_a_zero_and_keeps_the_run_working() {
    let home = unique_temp_dir("stub-disposition-return-zero");
    stage_runtime_config(&home, "return-zero");

    let output = run_rine_with_env(
        &fixture("stub_disposition"),
        &[],
        &[("HOME", home.to_str().unwrap())],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "return-zero lets the run end on the guest's own terms\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("broken_helper_returned:0"),
        "the slot answered zero in the return register\nstdout:\n{stdout}"
    );
    assert!(
        stdout.contains("run_survives_after_zero: ok"),
        "a later API still answers after the stubbed call\nstdout:\n{stdout}"
    );
    assert!(
        stderr.is_empty(),
        "return-zero keeps stderr clean\nstderr:\n{stderr}"
    );
}

#[test]
fn raise_faults_the_chain_with_a_record_naming_the_slot() {
    let home = unique_temp_dir("stub-disposition-raise");
    stage_runtime_config(&home, "raise");

    let capture = run_captured("stub_disposition", &[], &[("HOME", home.to_str().unwrap())]);
    assert_eq!(
        capture.exit_code,
        Some(FAULT_ENDED_EXIT_CODE),
        "the raise disposition leaves through the exit-code stage\nstdout:\n{}\nstderr:\n{}",
        capture.stdout_text,
        capture.stderr_text
    );
    assert!(
        !capture.stdout_text.contains("broken_helper_returned"),
        "raise never returns to the guest\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "raise keeps stderr clean\nstderr:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for the synthesized fault, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        record.exception_code, 0x406E_0001,
        "RINE_UNIMPLEMENTED_EXPORT names the synthesized fault"
    );
    assert_eq!(
        (record.dll.as_deref(), record.function.as_deref()),
        (Some("kernel32.dll"), Some("broken_helper")),
        "the record names the DLL and function the fallback served"
    );
    assert_eq!(
        record.maturity.as_deref(),
        Some("unimplemented"),
        "the record names the registry's maturity tag for the slot"
    );
    assert_eq!(
        record.fault_address, 0,
        "a slot that never ran guest code names no fault address"
    );
    assert!(
        matches!(record.disposition, -1..=1),
        "the disposition completes with the filter stage's answer"
    );

    // Issue #35: the unimplemented-export fallback keeps publishing its
    // disposition lane — the fault record above — and not an `ApiCall`
    // event: the recording wrapper only sits over registered exports, so
    // the same call is never recorded twice.
    // Issue #35: the recording wrapper sits over registered exports only.
    // `broken_helper` answers through the registry's unimplemented fallback
    // and its configured disposition, so the call above streams as a fault
    // record, never as an `ApiCall` event. The fixture's calls to registered
    // exports do cross a wrapper (issue #34).
    assert!(
        !capture.events.iter().any(|event| matches!(
            event,
            DevEvent::ApiCall { name, .. } if name == "broken_helper"
        )),
        "the unimplemented call answers as a fault record, not an ApiCall event"
    );
}
