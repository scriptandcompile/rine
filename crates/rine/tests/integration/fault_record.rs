//! Issue #29: faults reaching rine's dispatcher stream named records on
//! the dev socket, and the crash lane that predates the record stays green.
//! Issue #30: the chain ends through the TerminateProcess exit-code path,
//! and a filter that terminates leaves the run with the guest's own code.

use std::time::Duration;

use rine_channel::DevEvent;

use super::common::{fixture, run_rine_with_env, unique_temp_dir, wake_the_dev_socket_reader};

/// Runs a fixture beside a bound dev socket and collects every event the
/// dispatcher streams, following the pattern the loader tests set.
struct Capture {
    exit_code: Option<i32>,
    stdout_text: String,
    stderr_text: String,
    events: Vec<DevEvent>,
}

fn run_captured(fixture_name: &str) -> Capture {
    let socket_dir = unique_temp_dir("fault-record-socket");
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
    let output = run_rine_with_env(
        &fixture(fixture_name),
        &[],
        &[("RINE_DEV_SOCKET", socket.to_str().unwrap())],
    );
    wake_the_dev_socket_reader(&socket);
    let events = receiver.join().expect("the dev socket reader");
    Capture {
        exit_code: output.status.code(),
        stdout_text: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr_text: String::from_utf8_lossy(&output.stderr).into_owned(),
        events,
    }
}

fn fault_events(events: &[DevEvent]) -> Vec<&rine_types::fault_record::FaultRecord> {
    events
        .iter()
        .filter_map(|event| match event {
            DevEvent::FaultRecord { record } => Some(record),
            _ => None,
        })
        .collect()
}

#[test]
fn the_access_violation_lands_a_named_record_on_the_dev_socket() {
    // The fixture faults at a known unmapped address: the record names the
    // access violation and the fault address. The fixture installs no
    // filter of its own, but the guest's C runtime does at startup, and
    // that filter answers the chain, so the disposition names its answer.
    let capture = run_captured("fault_access_violation");
    assert_eq!(
        capture.exit_code,
        Some(139),
        "the crash lane keeps 128 + SIGSEGV\nstderr:\n{}",
        capture.stderr_text
    );
    assert!(
        capture.stdout_text.contains("before_fault: ok"),
        "the guest reached the fault line: {}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "a default run keeps rine's log lines off the wire:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for one fault, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        record.exception_code, 0xC000_0005,
        "EXCEPTION_ACCESS_VIOLATION"
    );
    assert_eq!(
        record.fault_address, 0xdead,
        "the record names the fault address"
    );
    // The fixture installs no filter of its own, but the guest's C runtime
    // does at startup, and its handler chains the fault through and answers
    // with EXCEPTION_CONTINUE_EXECUTION. The record names whatever the
    // installed filter settled on.
    assert_eq!(
        record.disposition,
        rine_types::fault_record::EXCEPTION_CONTINUE_EXECUTION,
        "the disposition names the filter's own answer"
    );
}

#[test]
fn the_illegal_instruction_answers_an_illegal_instruction_record() {
    // ud2 arrives as SIGILL: the record names STATUS_ILLEGAL_INSTRUCTION,
    // and the guest's filter answers with EXCEPTION_EXECUTE_HANDLER, which
    // the record carries as the disposition the filter settled on.
    let capture = run_captured("fault_illegal_instruction");
    assert_eq!(
        capture.exit_code,
        Some(132),
        "the crash lane keeps 128 + SIGILL\nstderr:\n{}",
        capture.stderr_text
    );
    assert!(
        capture.stdout_text.contains("seh_filter_called: ok"),
        "the guest's own filter ran: {}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "a default run keeps rine's log lines off the wire:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for one fault, got {:?}",
            records.len()
        );
    };
    assert_eq!(
        record.exception_code, 0xC000_001D,
        "STATUS_ILLEGAL_INSTRUCTION"
    );
    assert_eq!(
        record.fault_address, 0,
        "the fault schema names no address here"
    );
    assert_eq!(
        record.disposition, 1,
        "the filter's EXCEPTION_EXECUTE_HANDLER completes the record"
    );
}

#[test]
fn a_filter_that_terminates_leaves_the_run_with_the_guests_own_code_through_the_loader() {
    // Issue #30: the fixture's filter calls TerminateProcess while the
    // dispatcher's filter stage is in progress. The chain never reaches the
    // dispatcher's own exit path, so 42 — not 128 + SIGSEGV — ends the
    // run, and the terminate path writes the run record itself: the atexit
    // seam a clean run leaves through never runs.
    let record_path = unique_temp_dir("terminate-record").join("run.json");
    let home = unique_temp_dir("terminate-home");
    let output = run_rine_with_env(
        &fixture("fault_filter_terminates"),
        &[],
        &[
            ("RINE_RUN_RECORD", record_path.to_str().unwrap()),
            ("HOME", home.to_str().unwrap()),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "the run leaves with the guest's own code\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout_text = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout_text.contains("filter_terminates: ok"),
        "the filter ran before the exit path: {stdout_text}"
    );
    assert!(
        output.stderr.is_empty(),
        "the terminate lane keeps rine's log lines off the wire:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let written = std::fs::read_to_string(&record_path)
        .unwrap_or_else(|error| panic!("{} must hold the record: {error}", record_path.display()));
    let record: serde_json::Value = written.parse().expect("the record must be JSON");
    assert_eq!(
        record.get("schema").and_then(serde_json::Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        record
            .get("outcome")
            .and_then(|outcome| outcome.get("exit_code"))
            .and_then(serde_json::Value::as_i64),
        Some(42),
        "the record names the code the exit-code path named"
    );
}

#[test]
fn the_int1_probe_answers_a_named_single_step_record() {
    // Issue #31: the `int 1` INT1 probe arrives as a SIGSEGV the kernel
    // spells SI_KERNEL, since no debug register can attribute it, and
    // the dispatcher answers the single-step code where it once named
    // the access violation. The exit-code stage ends the run clean with
    // 128 + SIGSEGV as the exit code, the run never falling to a signal.
    let capture = run_captured("fault_int1");
    assert_eq!(
        capture.exit_code,
        Some(139),
        "the INT1 lane exits clean with the SIGSEGV number\nstderr:\n{}",
        capture.stderr_text
    );
    assert!(
        capture.stdout_text.contains("int1_filter_called: ok"),
        "the guest's filter ran for the probe: {}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "a default run keeps rine's log lines off the wire:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for one probe, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        record.exception_code, 0x8000_0004,
        "STATUS_SINGLE_STEP names the INT1 lane"
    );
    assert_eq!(
        record.fault_address, 0,
        "the debug probe names no guest address"
    );
    assert_eq!(
        record.disposition, 1,
        "the filter's EXCEPTION_EXECUTE_HANDLER completes the record"
    );
}

#[test]
fn the_icebp_probe_answers_a_named_breakpoint_record() {
    // Issue #31: the 0xF1 ICEBP probe reaches the dispatcher as the
    // kernel's debug trap, trap number 1, where the run once died of a
    // default SIGTRAP kill. The record names the breakpoint code, and
    // the exit-code stage ends the run clean with 128 + SIGTRAP.
    let capture = run_captured("fault_icebp");
    assert_eq!(
        capture.exit_code,
        Some(133),
        "the trap lane exits clean with the SIGTRAP number\nstderr:\n{}",
        capture.stderr_text
    );
    assert!(
        capture.stdout_text.contains("icebp_filter_called: ok"),
        "the guest's filter ran for the probe: {}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "a default run keeps rine's log lines off the wire:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for one probe, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        record.exception_code, 0x8000_0003,
        "STATUS_BREAKPOINT names the ICEBP lane"
    );
    assert_eq!(
        record.fault_address, 0,
        "the debug probe names no guest address"
    );
    assert_eq!(
        record.disposition, 1,
        "the filter's EXCEPTION_EXECUTE_HANDLER completes the record"
    );
}

#[test]
fn the_hardware_single_step_answers_a_named_single_step_record() {
    // Issue #31: a TF step armed in the guest's own flags arrives as the
    // kernel's single-step trap, trap number 2, where the run once died
    // of a default SIGTRAP kill. The record names the single-step code,
    // and the exit-code stage ends the run clean with 128 + SIGTRAP.
    let capture = run_captured("fault_single_step");
    assert_eq!(
        capture.exit_code,
        Some(133),
        "the step lane exits clean with the SIGTRAP number\nstderr:\n{}",
        capture.stderr_text
    );
    assert!(
        capture
            .stdout_text
            .contains("single_step_filter_called: ok"),
        "the guest's filter ran for the step: {}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "a default run keeps rine's log lines off the wire:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for one step trap, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        record.exception_code, 0x8000_0004,
        "STATUS_SINGLE_STEP names the hardware single-step"
    );
    assert_eq!(
        record.fault_address, 0,
        "the step trap names no guest address"
    );
    assert_eq!(
        record.disposition, 1,
        "the filter's EXCEPTION_EXECUTE_HANDLER completes the record"
    );
}

#[test]
fn the_int3_probe_answers_a_named_breakpoint_record() {
    // Issue #31: SIGTRAP joins rine's fatal signals, so the int3 trap
    // reaches the dispatcher instead of default-killing the run, and the
    // record names the breakpoint code. The exit-code stage answers
    // 128 + SIGTRAP (133) as the run's clean exit code.
    let capture = run_captured("fault_breakpoint");
    assert_eq!(
        capture.exit_code,
        Some(133),
        "the breakpoint lane exits clean with the SIGTRAP number\nstderr:\n{}",
        capture.stderr_text
    );
    assert!(
        capture.stdout_text.contains("breakpoint_filter_called: ok"),
        "the guest's filter ran for the trap: {}",
        capture.stdout_text
    );
    assert!(
        capture.stderr_text.is_empty(),
        "a default run keeps rine's log lines off the wire:\n{}",
        capture.stderr_text
    );

    let records = fault_events(&capture.events);
    let [record] = records.as_slice() else {
        panic!(
            "exactly one fault record streams for one trap, got {:?}\nall events: {:?}",
            records.len(),
            capture.events.len()
        );
    };
    assert_eq!(
        record.exception_code, 0x8000_0003,
        "STATUS_BREAKPOINT names the SIGTRAP lane"
    );
    assert_eq!(
        record.fault_address, 0,
        "the breakpoint trap names no guest address"
    );
    assert_eq!(
        record.disposition, 1,
        "the filter's EXCEPTION_EXECUTE_HANDLER completes the record"
    );
}
