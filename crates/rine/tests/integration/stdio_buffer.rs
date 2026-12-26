//! Issue #106: the msvcrt `setvbuf` and `fflush` exports cross the real
//! ABI. The fixture picks `_IONBF` on stdout and interleaves msvcrt
//! `puts` bytes with direct `WriteFile` bytes: a stream told `_IONBF`
//! answers at the call, and `fflush` lands pending bytes at the call, so
//! the captured bytes keep the order the guest made its calls in.

use crate::common::{fixture, run_rine_with_env};

/// Runs the stdio-buffer fixture once on the guest's own stdout.
#[test]
fn stdio_buffer_writes_answer_at_their_calls() {
    let output = run_rine_with_env(&fixture("stdio_buffer"), &[], &[]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the fixture found its streams and modes, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("stdio_buffer_order: ok"),
        "the fixture's stream calls answered: {stdout}"
    );

    let positions: Vec<usize> = ["P1", "W1", "P2", "W2"]
        .iter()
        .map(|marker| {
            stdout
                .find(marker)
                .unwrap_or_else(|| panic!("marker {marker} reached the capture: {stdout}"))
        })
        .collect();
    for pair in positions.windows(2) {
        assert!(
            pair[0] < pair[1],
            "the capture keeps the order the guest called in: {stdout}"
        );
    }
}
