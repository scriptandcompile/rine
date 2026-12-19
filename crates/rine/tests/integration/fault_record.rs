//! Issue #29: faults reaching rine's dispatcher stream named records on
//! the dev socket, and the crash lane that predates the record stays green.

use std::time::Duration;

use rine_channel::DevEvent;

use super::common::{fixture, run_rine_with_env, unique_temp_dir};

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
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::bind(&socket).expect("dev socket connection");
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
