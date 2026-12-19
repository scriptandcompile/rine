use std::process::Command;

use rine_common_kernel32::process::{
    run_with_unhandled_exception_filter, set_unhandled_exception_filter, terminate_process,
};
use rine_types::handles::HANDLE;

const CHILD_ENV: &str = "RINE_FAULT_FILTER_CHILD";
const FILTER_MARKER: &[u8] = b"RINE_UNHANDLED_FILTER_CALLED\n";
const TERMINATE_CHILD_ENV: &str = "RINE_FAULT_FILTER_TERMINATE_CHILD";
const TERMINATE_MARKER: &[u8] = b"RINE_UNHANDLED_FILTER_TERMINATED\n";
const GUEST_EXIT_CODE: u32 = 42;

fn mark_filter_call() -> i32 {
    unsafe {
        libc::write(
            libc::STDERR_FILENO,
            FILTER_MARKER.as_ptr().cast(),
            FILTER_MARKER.len(),
        );
    }
    1
}

#[cfg(all(target_arch = "x86", target_pointer_width = "32"))]
unsafe extern "stdcall" fn test_top_level_filter(_exception_ptr: usize) -> i32 {
    mark_filter_call()
}

#[cfg(not(all(target_arch = "x86", target_pointer_width = "32")))]
unsafe extern "win64" fn test_top_level_filter(_exception_ptr: usize) -> i32 {
    mark_filter_call()
}

// The filter stage drives the exit-code stage itself: it marks stderr, then
// names its own exit code to the `self`-handle terminate. The dispatcher
// must never reach its own exit path, so the code it would name (128 +
// SIGSEGV) never travels.
#[cfg(all(target_arch = "x86", target_pointer_width = "32"))]
unsafe extern "stdcall" fn terminating_top_level_filter(_exception_ptr: usize) -> i32 {
    terminate_from_filter()
}

#[cfg(not(all(target_arch = "x86", target_pointer_width = "32")))]
unsafe extern "win64" fn terminating_top_level_filter(_exception_ptr: usize) -> i32 {
    terminate_from_filter()
}

fn terminate_from_filter() -> i32 {
    unsafe {
        libc::write(
            libc::STDERR_FILENO,
            TERMINATE_MARKER.as_ptr().cast(),
            TERMINATE_MARKER.len(),
        );
    }
    terminate_process(HANDLE::INVALID, GUEST_EXIT_CODE);
    // The current-process handle never answers false: the exit-code stage
    // leaves the process before the filter returns.
    unreachable!("terminating the current process does not return")
}

#[test]
fn unhandled_exception_filter_invoked_on_fatal_signal_subprocess() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let filter = test_top_level_filter as *const () as usize;
        let _ = set_unhandled_exception_filter(filter);

        run_with_unhandled_exception_filter(|| unsafe {
            libc::raise(libc::SIGSEGV);
        });

        panic!("child process should terminate via SIGSEGV handler before returning");
    }

    let current_test = "unhandled_exception_filter_invoked_on_fatal_signal_subprocess";
    let exe = std::env::current_exe().expect("failed to resolve current test binary path");
    let output = Command::new(exe)
        .arg("--exact")
        .arg(current_test)
        .arg("--nocapture")
        .env(CHILD_ENV, "1")
        .output()
        .expect("failed to launch subprocess for fatal signal test");

    assert!(!output.status.success(), "child unexpectedly succeeded");
    assert_eq!(
        output.status.code(),
        Some(128 + libc::SIGSEGV),
        "child exit code should represent SIGSEGV"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("RINE_UNHANDLED_FILTER_CALLED"),
        "expected filter marker in stderr, got:\n{stderr}"
    );
}

#[test]
fn filter_stage_drives_exit_code_stage_with_the_guests_own_code() {
    if std::env::var_os(TERMINATE_CHILD_ENV).is_some() {
        let filter = terminating_top_level_filter as *const () as usize;
        let _ = set_unhandled_exception_filter(filter);

        run_with_unhandled_exception_filter(|| unsafe {
            libc::raise(libc::SIGSEGV);
        });

        panic!("the terminating filter must leave the run before it returns");
    }

    let current_test = "filter_stage_drives_exit_code_stage_with_the_guests_own_code";
    let exe = std::env::current_exe().expect("failed to resolve current test binary path");
    let output = Command::new(exe)
        .arg("--exact")
        .arg(current_test)
        .arg("--nocapture")
        .env(TERMINATE_CHILD_ENV, "1")
        .output()
        .expect("failed to launch subprocess for terminating filter test");

    // The filter stage ran first: its stderr marker reaches the harness
    // before the exit-code stage ends the process. The stage then names 42,
    // not the host-signal arithmetic the dispatcher would name for an
    // unfiltered fault, and 42 is what the subprocess leaves with.
    assert_eq!(
        output.status.code(),
        Some(GUEST_EXIT_CODE as i32),
        "the guest's own exit code must reach the harness"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("RINE_UNHANDLED_FILTER_TERMINATED"),
        "the filter marker must precede the exit-code stage, got:\n{stderr}"
    );
}
