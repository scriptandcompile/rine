//! Issue #127: the guest's own string table answers `LoadStringA` and
//! `LoadStringW` with Windows' documented copy shape — no terminating null,
//! truncation to the caller's capacity, and `0` answers that leave the
//! caller's buffer untouched. The fixture prints a hex dump of every probe
//! buffer, so this lane pins the exact bytes for both arches.

use crate::common::{fixture, run_rine};

#[test]
fn test_string_resources_answer_from_the_guest_image() {
    let output = run_rine(&fixture("string_resources"), &[]);
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code().unwrap_or(-1);

    assert_eq!(
        code, 0,
        "\n--- string_resources ---\nexpected exit code 0, got {code}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_eq!(
        stdout,
        // id 1: plain answer in both entries; no terminator, tail sentinel.
        "A id=1 caps=64 ret=12 bytes: 46 69 72 73 74 20 73 74 72 69 6E 67 tail=5A\n\
         W id=1 caps=64 ret=12 units: 0046 0069 0072 0073 0074 0020 0073 0074 0072 0069 006E 0067 tail=005A\n\
         A id=1 caps=5 ret=5 bytes: 46 69 72 73 74 tail=5A\n\
         W id=1 caps=3 ret=3 units: 0046 0069 0072 tail=005A\n\
         A id=3 caps=64 ret=0 bytes: tail=5A\n\
         W id=3 caps=64 ret=0 units: tail=005A\n\
         A id=6 caps=64 ret=6 bytes: 91 92 93 94 85 E9 tail=5A\n\
         W id=6 caps=64 ret=6 units: 2018 2019 201C 201D 2026 00E9 tail=005A\n\
         A id=7 caps=5 ret=5 bytes: 44 6F 65 73 20 tail=5A\n\
         W id=7 caps=3 ret=3 units: 0044 006F 0065 tail=005A\n\
         A id=15 caps=64 ret=10 bytes: 69 64 20 66 69 66 74 65 65 6E tail=5A\n\
         A id=16 caps=64 ret=10 bytes: 69 64 20 73 69 78 74 65 65 6E tail=5A\n\
         A id=32 caps=64 ret=14 bytes: 67 65 72 6D 61 6E 20 76 61 72 69 61 6E 74 tail=5A\n\
         W id=32 caps=64 ret=14 units: 0067 0065 0072 006D 0061 006E 0020 0076 0061 0072 0069 0061 006E 0074 tail=005A\n\
         A id=4242 caps=64 ret=0 bytes: tail=5A\n\
         W id=4242 caps=64 ret=0 units: tail=005A\n\
         A id=1 caps=0 ret=0 bytes: tail=5A\n\
         A id=1 caps=-1 ret=0 bytes: tail=5A\n\
         A null-buffer ret=0\n\
         A id=1 caps=64 ret=12 bytes: 46 69 72 73 74 20 73 74 72 69 6E 67 tail=5A\n\
         W id=1 caps=64 ret=12 units: 0046 0069 0072 0073 0074 0020 0073 0074 0072 0069 006E 0067 tail=005A",
        "\n--- string_resources ---\nstdout mismatch\nstderr:\n{stderr}"
    );
}
