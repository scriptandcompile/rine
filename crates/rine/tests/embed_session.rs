//! Issue #66 (roadmap R7b): the typed session is the one entry point a
//! driver calls, and it hands back typed errors before any process exits.
//! This lane drives the session in-process — the process-seam lanes already
//! pin the CLI spelling of the same engine.
//!
//! One test lives in this target: a session claims the process, so a second
//! test that runs a session would answer with the rejection this lane names,
//! not the outcome it wants.

use std::path::Path;

use rine::session::{GuestSession, SessionError};
use rine_types::config::AppConfig;
use rine_types::run_record;

/// The bytes a probe reads and answers as AMD64: the session refuses the run
/// before it maps anything, so the loader never executes these bytes.
fn write_minimal_probe_pe64(path: &Path) {
    let mut bytes = vec![0u8; 0x90];
    bytes[0..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&(0x80u32).to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    bytes[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
    std::fs::write(path, bytes).expect("a minimal probe PE64 image");
}

#[test]
fn a_typed_session_run_refuses_a_hermetic_run_without_a_destination_and_then_refuses_the_process_second_attempt()
 {
    let dir = std::env::temp_dir().join("embed-session");
    std::fs::create_dir_all(&dir).expect("a lane temp dir");
    let guest = dir.join("embed_lane.exe");
    write_minimal_probe_pe64(&guest);

    // Redirect the app state tree into a fresh home: a hermetic run sees it
    // not at all (issue #50), and a refused run creates none of it.
    let home = dir.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    // SAFETY: this test target runs one test, so no other session test races
    // the environment.
    unsafe { std::env::set_var("HOME", &home) };

    // A typed config opts the run into the hermetic-runs contract: the app
    // state directory is never a fallback, so the destination input must
    // name the record's place outright (issue #50). The refusal names the
    // same diagnostic the CLI run prints.
    let error = GuestSession::new(&guest)
        .with_config(AppConfig::default())
        .run()
        .expect_err("a hermetic session with no destination is refused");
    assert!(
        matches!(error, SessionError::NoRunRecordDestination),
        "the missing destination refuses the run, not something else: {error}"
    );
    assert!(
        run_record::no_destination_diagnostic().contains(run_record::DESTINATION_ENV),
        "the refusal names the destination spelling a driver can set"
    );

    // The refusal wrote no state: nothing `ConfigManager` creates for a
    // plain run may exist yet. The process-seam lane
    // `run_record::a_hermetic_run_persists_no_state` pins the CLI spelling
    // of the same rule.
    assert_no_state_written(&home);

    // A process that ran a guest never runs a second one: the attempt is
    // rejected by name, with the first run's guest named back. The
    // registries a run stages are process-wide until roadmap R10 moves
    // them per-session.
    let error = GuestSession::new(&guest)
        .with_config_file(dir.join("embed_lane.toml"))
        .with_run_record_destination(run_record::Destination::Stdout)
        .run()
        .expect_err("a second session run in one process is rejected");
    assert!(
        matches!(error, SessionError::GuestAlreadyRan { ref first_run, .. } if *first_run == guest),
        "the second attempt answers with the named error, not {error}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The state tree the refused typed run must never have written: the
/// state root under the lane home, and the per-app directory it would hold.
fn assert_no_state_written(home: &Path) {
    assert!(
        !home.join(".rine").exists(),
        "a hermetic typed run whose destination is missing creates no state root"
    );
    for root in [".config", ".local", ".wine"] {
        let path = home.join(root);
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("the lane home should be readable: {e}"),
        };
        let leftovers: Vec<String> = entries
            .map(|entry| {
                entry
                    .expect("a readable state dir")
                    .file_name()
                    .to_string_lossy()
                    .into()
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "the refused typed run wrote state under {path:?}: {leftovers:?}"
        );
    }
}
