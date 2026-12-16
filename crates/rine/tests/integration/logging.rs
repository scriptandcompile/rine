//! rine's own logs are opt-in (issue #9). A default run puts the guest's
//! output on stderr only. `RUST_LOG` puts rine's log lines back, per level or
//! per target, without a rebuild.

use super::common::{fixture, fixture_arch, run_rine, run_rine_with_env};

/// The guest fixture speaks on stdout only. Any rine log line that reaches
/// stderr breaks the default run the wire contract asks for.
const GUEST: &str = "hello_puts";
const GUEST_GREETING: &str = "Hello from rine!";

/// One log line every rine run writes before the guest starts, at INFO. Used
/// only to spot rine's logs leaking onto the wire.
const RINE_LOG_MARK: &str = "loading PE";

/// The x86 helper runtime logs this line, and the launcher does not. The
/// x86 rows use it to check the helper runtime's own subscriber.
const HELPER_LOG_MARK: &str = "validated 32-bit executable";

#[test]
fn default_run_leaves_stderr_to_the_guest() {
    let output = run_rine(&fixture(GUEST), &[]);

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "a default run should succeed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_eq!(
        stdout.trim_end(),
        GUEST_GREETING,
        "the guest still writes its own stdout\nstderr:\n{stderr}"
    );
    assert!(
        stderr.is_empty(),
        "a default run must not put rine's log lines on stderr: {stderr}"
    );
}

#[test]
fn failed_default_run_holds_rine_log_lines_off_stderr() {
    let output = run_rine(
        std::path::Path::new("/nonexistent/rine-logging-test.exe"),
        &[],
    );

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_ne!(
        output.status.code(),
        Some(0),
        "a guest that is not there should fail the run\nstderr:\n{stderr}"
    );
    assert!(
        !stderr.contains(RINE_LOG_MARK),
        "a failed default run should hold rine's log lines off stderr too:\n{stderr}"
    );
    assert!(
        stderr.contains("/nonexistent/rine-logging-test.exe"),
        "the failed run still gives the user a report naming the guest:\n{stderr}"
    );
}

#[test]
fn rust_log_directives_switch_rine_log_lines_on_and_off() {
    // The mark above is INFO, so only a directive of info or below puts it on
    // stderr. Every row also proves the directive parsed (the guest still
    // runs) and that the logging never touches the guest's stdout.
    for (directive, expect_log_lines) in [
        ("off", false),
        ("error", false),
        ("warn", false),
        ("info", true),
        ("debug", true),
        ("trace", true),
        ("rine=debug", true),
        ("not_a_target_of_rine=debug", false),
    ] {
        let output = run_rine_with_env(&fixture(GUEST), &[], &[("RUST_LOG", directive)]);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        assert_eq!(
            output.status.code(),
            Some(0),
            "`RUST_LOG={directive}` should still run the guest\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert_eq!(
            stdout.trim_end(),
            GUEST_GREETING,
            "`RUST_LOG={directive}` must not move the guest's output\nstderr:\n{stderr}"
        );
        assert_eq!(
            stderr.contains(RINE_LOG_MARK),
            expect_log_lines,
            "`RUST_LOG={directive}` put the log lines where they should not be:\n{stderr}"
        );
        // A directive the env-filter parser cannot read is dropped with an
        // "ignoring" line on stderr; a target that matches nothing parses
        // silently, which is what the `not_a_target_of_rine` row asks for.
        assert!(
            !stderr.contains("ignoring `"),
            "`RUST_LOG={directive}` should parse as an env-filter directive:\n{stderr}"
        );

        if fixture_arch() == "x86" {
            // The x86 helper runtime has its own subscriber, so it takes the
            // directive too.
            assert_eq!(
                stderr.contains(HELPER_LOG_MARK),
                expect_log_lines,
                "`RUST_LOG={directive}` left the x86 helper runtime's log lines in the wrong place:\n{stderr}"
            );
        }
    }
}
