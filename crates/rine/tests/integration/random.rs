//! Issue #55: the `[determinism]` seed drives the random values the
//! msvcrt runtime hands out. The random fixture prints the stream its
//! config seed starts through kernel32 `WriteFile`, so two seeded runs of
//! one fixture answer byte-identically on stdout, and another seed
//! answers a different first value. The process seam spawns the built
//! launcher with the config arriving by flag, and the assertions read the
//! guest's own stdout bytes.

use std::path::Path;

use crate::common::{fixture, fixture_arch, run_rine_with_env, unique_temp_dir, x86_helper};

/// The seed the lane spells, spelled the way the section names it.
const LANE_SEED: u64 = 7;

/// Runs the random fixture once against the config text the lane spells,
/// and hands back its stdout bytes.
fn run_random(tag: &str, config: &str) -> Vec<u8> {
    let scratch = unique_temp_dir(&format!("random-{tag}-scratch"));
    let lane_dir = unique_temp_dir(&format!("random-{tag}-lane"));
    let home = unique_temp_dir(&format!("random-{tag}-home"));
    let record = unique_temp_dir(&format!("random-{tag}-record")).join("run.json");
    let lane = lane_dir.join(format!("{tag}.toml"));
    std::fs::write(&lane, config).expect("the named config file must be writable");

    let output = run_rine_with_env(
        &fixture("random"),
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &hermetic_envs(&home, &scratch, &record),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "the random run must reach its guest, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// Runs the random fixture once against the seed the config spells.
fn seeded_run(tag: &str, seed: u64) -> Vec<u8> {
    run_random(tag, &format!("[determinism]\nseed = {seed}\n"))
}

/// The scratch homes a hermetic run needs: a config arriving by flag
/// persists nothing, and the record lands where the run names it. (The
/// clock lane's shape, issue #52.)
fn hermetic_envs<'a>(
    home: &'a Path,
    scratch: &'a Path,
    record: &'a Path,
) -> [(&'a str, &'a str); 3] {
    [
        (
            "HOME",
            home.to_str().expect("a temp path that is plain UTF-8"),
        ),
        (
            "RINE_STATE_DIR",
            scratch.to_str().expect("a temp path that is plain UTF-8"),
        ),
        (
            "RINE_RUN_RECORD",
            record.to_str().expect("a temp path that is plain UTF-8"),
        ),
    ]
}

/// Both arches run the lane: the x86 suite adds the `rine32` helper, whose
/// own msvcrt image reads the same seed the launcher forwards.
fn require_x86_helper() {
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 random lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }
}

#[test]
fn two_seeded_runs_of_the_random_fixture_answer_byte_identically() {
    require_x86_helper();

    let first_stdout = seeded_run("first", LANE_SEED);
    let second_stdout = seeded_run("second", LANE_SEED);
    assert_eq!(
        second_stdout, first_stdout,
        "one seed answers twice across two runs"
    );

    let stdout = String::from_utf8_lossy(first_stdout.as_slice());
    assert!(
        stdout.contains("random: ok") && stdout.contains("rand_reseed: ok"),
        "the fixture printed its stream, stdout: {stdout}"
    );
}

#[test]
fn another_seed_answers_a_different_stream() {
    if fixture_arch() != "x64" {
        return;
    }

    let seven = String::from_utf8_lossy(&seeded_run("seven", LANE_SEED)).into_owned();
    let nine = String::from_utf8_lossy(&seeded_run("nine", 9)).into_owned();

    let answer_of = |stdout: &str| {
        stdout
            .lines()
            .find(|line| line.starts_with("rand_first="))
            .unwrap_or_else(|| {
                panic!("the fixture printed its first stream value, stdout: {stdout}")
            })
            .to_owned()
    };
    assert_ne!(
        answer_of(&seven),
        answer_of(&nine),
        "the seed the config spells drives the value the runtime hands out"
    );
}

#[test]
fn no_seed_spelled_leaves_the_random_stream_answering() {
    if fixture_arch() != "x64" {
        return;
    }

    // No seed, just the clock epoch: today's stream answers either way,
    // started from the host wall clock below the epoch the run fixed. The
    // random lane answers the seed on its own, clock or no clock.
    let unseeded = run_random("unseeded", "[determinism]\nepoch = 946_684_800\n");
    let stdout = String::from_utf8_lossy(&unseeded);
    assert!(
        stdout.contains("random: ok") && stdout.contains("rand_first="),
        "the stream answers today's way with no seed spelled, stdout: {stdout}"
    );
}
