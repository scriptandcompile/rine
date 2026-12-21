//! Issue #53: the launcher's runtime section gives the run a per-run hang
//! budget at the exec seam. A guest still holding its entry point when the
//! budget expires leaves by the launcher's failure exit — stop report, failure
//! code, staged run record — so differential lanes (roadmap R9) and plain CI
//! runs never lean on the integration harness's outer process-group kill for
//! one wedged guest. The x86 lane pins the budget through the `rine32`
//! dispatch path, where the helper runtime arms the same budget from the
//! same config and the launcher propagates the helper's stop.

use std::path::Path;
use std::time::Instant;

use serde_json::Value;

use super::common::{fixture, run_rine_with_env, unique_temp_dir, x86_helper};

/// The budget that stops the wedged fixture: whole seconds, far inside the
/// harness's 60-second outer beat, far before the fixture's ten-minute sleep
/// could ever end.
const STOP_BUDGET_SECS: u64 = 1;

fn read_record(path: &Path) -> Value {
    let written = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{} must hold the record: {error}", path.display()));
    written.parse().expect("the record must be JSON")
}

/// Both runtimes must exist for the lane: an x86 run dispatches to the
/// helper runtime, which arms the budget at its own exec seam.
fn require_x86_helper() {
    if super::common::fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 hang-budget lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }
}

#[test]
fn a_wedged_guest_outliving_its_budget_leaves_by_the_failure_exit() {
    // The fixture wedges: it holds its entry point in a ten-minute sleep.
    // The budget must fire first, and the harness's own outer beat must not
    // end the run — a group kill leaves no exit code and no record, while
    // the budget's stop answers with the launcher's failure code, a stop
    // report on stderr, and a staged record naming the stopped run.
    require_x86_helper();

    let guest = fixture("hang_budget");
    let home = unique_temp_dir("hang-budget-home");
    let lane = unique_temp_dir("hang-budget-lane").join("lane.toml");
    std::fs::write(
        &lane,
        format!("[runtime]\nhang_budget_secs = {STOP_BUDGET_SECS}\n"),
    )
    .expect("the named config file must be writable");
    let record_path = unique_temp_dir("hang-budget-record").join("run.json");

    let start = Instant::now();
    let output = run_rine_with_env(
        &guest,
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &[
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "RINE_RUN_RECORD",
                record_path
                    .to_str()
                    .expect("a temp path that is plain UTF-8"),
            ),
        ],
    );
    let elapsed = start.elapsed();

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(1),
        "the stopped run answers with the launcher's failure exit, not a \
         signal kill and not the harness beat\nstdout:{stdout}\nstderr:{stderr}"
    );
    assert!(
        elapsed.as_secs() < 30,
        "the budget fired at {STOP_BUDGET_SECS}s, not the harness's outer bound: \
         the run took {elapsed:?}\nstdout:{stdout}\nstderr:{stderr}"
    );
    assert!(
        stdout.contains("wedged: entry point holds the sleep"),
        "the budget outlived the entry point, not the guest's first line: \
         stdout:{stdout}\nstderr:{stderr}"
    );
    assert!(
        stderr.contains("hang budget"),
        "the stop report names the budget that expired: stdout:{stdout}\nstderr:{stderr}"
    );
    assert!(
        !stdout.contains("woke_up"),
        "a wedged run may not wake its sleep: stdout:{stdout}\nstderr:{stderr}"
    );

    // The exit seam the staged record rides writes the stop: the record
    // names the run, the image the loader mapped before entry, and the
    // failure exit the stop left with (the exit-code stage precedent of
    // issue #30).
    let record = read_record(&record_path);
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1"),
        "the stopped run still stamps its record"
    );
    assert!(
        record
            .get("loaded")
            .and_then(|loaded| loaded.get("actual_base"))
            .and_then(Value::as_str)
            .is_some(),
        "the record names the image the loader mapped before the entry point wedged"
    );
    assert_eq!(
        record
            .get("outcome")
            .and_then(|outcome| outcome.get("exit_code"))
            .and_then(Value::as_i64),
        Some(1),
        "the record's outcome names the failure exit the budget stopped the run with"
    );
}

#[test]
fn a_budgeted_run_leaves_a_completing_guest_and_its_record_alone() {
    // A configured budget says nothing to a guest that returns from its
    // entry point: the run keeps its exit code, its record names the
    // completed run, and no stop report touches stderr.
    require_x86_helper();

    let guest = fixture("exit_code");
    let home = unique_temp_dir("budget-clean-home");
    let lane = unique_temp_dir("budget-clean-lane").join("lane.toml");
    std::fs::write(&lane, "[runtime]\nhang_budget_secs = 30\n")
        .expect("the named config file must be writable");
    let record_path = unique_temp_dir("budget-clean-record").join("run.json");

    let output = run_rine_with_env(
        &guest,
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &[
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "RINE_RUN_RECORD",
                record_path
                    .to_str()
                    .expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(42),
        "a completing guest keeps its exit code under a configured budget, stderr: {stderr}"
    );
    assert!(
        !stderr.contains("hang budget"),
        "a budget that never expires prints nothing: {stderr}"
    );

    let record = read_record(&record_path);
    assert_eq!(
        record
            .get("outcome")
            .and_then(|outcome| outcome.get("exit_code"))
            .and_then(Value::as_i64),
        Some(42),
        "the record names the completed run, budget and all"
    );
}
