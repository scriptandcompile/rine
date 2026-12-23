//! This integration target runs every built conformance case twice —
//! under `wine` once as the reference capture, then under rine through the
//! CLI process seam beside the dev socket — and diffs the captures it
//! collects (issue #81, roadmap R9a). The human summary names each case,
//! both engines' answers, and any diff lines; raw captures and
//! `report.json` stay under `target/conformance/` for filing.
//!
//! The lane skips when `wine` is absent from `PATH` and when the
//! conformance binaries were never built — the optional-prerequisite skip
//! story the x86 helper lane already tells. Run it with `--nocapture` to
//! see the summary of a passing lane:
//!
//! ```text
//! cargo test -p rine --test conformance -- --nocapture
//! ```

// The differential lane reuses the integration lanes' process-seam and
// dev-socket helpers; its unused halves of that module stay silent here.
#[allow(dead_code)]
#[path = "integration/common.rs"]
mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

/// Every built conformance guest binary, by case name. The build script
/// discovers cases from sources, so the lane discovers them from build
/// outputs: a new case source cannot land half-wired, silently never run.
fn built_cases() -> Vec<(String, PathBuf)> {
    let bin_dir = common::workspace_root().join("conformance/bin/x64");
    let Ok(entries) = fs::read_dir(bin_dir) else {
        return Vec::new();
    };
    let mut cases: Vec<(String, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "exe"))
        .map(|path| {
            (
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                path,
            )
        })
        .collect();
    cases.sort();
    cases
}

/// `wine` off the host PATH, the way the x86 helper lane finds its staged
/// helper: when the reference engine is absent, the lane skips.
fn wine_on_path() -> Option<PathBuf> {
    let raw = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&raw) {
        let candidate = dir.join("wine");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// The reference run's capture: exit code plus both output streams.
struct WineCapture {
    exit_code: Option<i32>,
    stdout_text: String,
    stderr_text: String,
}

/// Runs the case under `wine` with wine's own log noise silenced and a
/// fresh temporary `WINEPREFIX`, so the reference capture stays clean and
/// one run never reuses another's prefix.
fn run_wine(wine: &Path, case: &Path) -> WineCapture {
    let prefix = common::unique_temp_dir("conformance-wineprefix");
    let mut cmd = Command::new(wine);
    cmd.arg(case);
    cmd.env("WINEDEBUG", "-all");
    cmd.env("WINEPREFIX", &prefix);
    let output = common::run_with_bounded_time(cmd);
    let _ = fs::remove_dir_all(&prefix);
    WineCapture {
        exit_code: output.status.code(),
        stdout_text: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr_text: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// True when a token spells a pointer: an `0x`-prefixed hex answer, either
/// engine's answer of that shape.
fn is_pointer_shaped(token: &str) -> bool {
    match token.strip_prefix("0x") {
        Some(hex) => !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()),
        None => false,
    }
}

fn is_number(token: &str) -> bool {
    let digits = token.strip_prefix('-').unwrap_or(token);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// The keys the case source uses to name its id- and clock-shaped answers
/// (the probe case's spellings; extend beside a new case that names an
/// answer this way). A pointer answer needs no key: its `0x` shape names it.
fn keyed_collapse(key: &str) -> Option<&'static str> {
    match key {
        "pid:" | "tid:" => Some("<id>"),
        "tick:" => Some("<clock>"),
        _ => None,
    }
}

/// Collapses one capture line: every pointer-shaped token to `0xptr`, and
/// every number behind an id or clock key to `<id>`/`<clock>`, so the diff
/// reports semantic divergence rather than engine noise.
fn normalize_line(line: &str) -> String {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let collapse = tokens.first().copied().and_then(keyed_collapse);
    tokens
        .iter()
        .enumerate()
        .map(|(i, token)| match (is_pointer_shaped(token), collapse) {
            (true, _) => "0xptr".to_string(),
            (false, Some(placeholder)) if i > 0 && is_number(token) => {
                placeholder.to_string()
            }
            _ => token.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalizes a capture before the comparison (issue #81): pointer-shaped
/// answers, thread and process ids, and clock-dependent answers collapse.
fn normalize_capture(text: &str) -> String {
    text.lines().map(normalize_line).collect::<Vec<_>>().join("\n")
}

/// The line-numbered pairs where the normalized captures answer differently,
/// the raw pair side by side for the human summary and the report.
fn diff_captures(wine: &str, rine: &str) -> Vec<DiffRow> {
    let wine: Vec<&str> = wine.lines().collect();
    let rine: Vec<&str> = rine.lines().collect();
    (0..wine.len().max(rine.len()))
        .filter_map(|i| {
            let wine = wine.get(i).copied().unwrap_or("<no line>");
            let rine = rine.get(i).copied().unwrap_or("<no line>");
            (wine != rine).then(|| DiffRow {
                line: i + 1,
                wine: wine.to_string(),
                rine: rine.to_string(),
            })
        })
        .collect()
}

#[derive(Serialize)]
struct DiffRow {
    line: usize,
    wine: String,
    rine: String,
}

#[derive(Serialize)]
struct CaseReport {
    case: String,
    status: &'static str,
    wine_exit: Option<i32>,
    rine_exit: Option<i32>,
    exit_match: bool,
    stdout_match: bool,
    /// The rine run's `ApiCall` and other dev rows ride the capture; the
    /// filing human names the exports and maturity tags from them.
    rine_dev_events: usize,
    diff_lines: Vec<DiffRow>,
    capture_dir: String,
}

#[derive(Serialize)]
struct LaneReport {
    format: &'static str,
    cases: Vec<CaseReport>,
}

/// Prints an exit code the way a human filing the report reads it: the
/// number, or the signal a run died on.
fn exit_label(code: Option<i32>) -> String {
    match code {
        Some(code) => code.to_string(),
        None => "signal".to_string(),
    }
}

#[test]
fn differential_lane_diffs_each_built_case() {
    let built = built_cases();
    let wine = wine_on_path();
    if wine.is_none() {
        eprintln!("conformance lane: no `wine` on PATH — the whole lane skips.");
    }
    if built.is_empty() {
        eprintln!(
            "conformance lane: no built conformance binaries — run `conformance/build.sh` first."
        );
    }
    let Some(wine) = wine else { return };
    if built.is_empty() {
        return;
    }

    let report_root = common::workspace_root().join("target/conformance");
    // Last run's captures for a removed or renamed case must not stay on
    // disk as if they belonged to a case the fresh report names.
    fs::remove_dir_all(&report_root).ok();
    fs::create_dir_all(&report_root).expect("the report dir under target/");

    let mut reports = Vec::new();
    let mut diverged: Vec<String> = Vec::new();
    for (name, case) in &built {
        let wine_capture = run_wine(&wine, case);
        let rine_capture = common::run_captured_path(case, &[], &[]);

        let wine_norm = normalize_capture(&wine_capture.stdout_text);
        let rine_norm = normalize_capture(&rine_capture.stdout_text);
        let diff_lines = diff_captures(&wine_norm, &rine_norm);
        // Two runs killed by a signal answer no exit comparison at all: no
        // code to match, and a divergence worth filing.
        let exit_match = matches!(
            (wine_capture.exit_code, rine_capture.exit_code),
            (Some(wine), Some(rine)) if wine == rine
        );
        let stdout_match = diff_lines.is_empty();
        // A matching case reports pass; the lane compares stdout captures
        // whole and exit codes always.
        let status = if exit_match && stdout_match {
            "pass"
        } else {
            "divergence"
        };

        let capture_dir = report_root.join(name);
        fs::create_dir_all(&capture_dir).expect("the case's capture dir");
        fs::write(capture_dir.join("wine.stdout"), &wine_capture.stdout_text)
            .expect("wine's raw stdout for filing");
        fs::write(capture_dir.join("wine.stderr"), &wine_capture.stderr_text)
            .expect("wine's raw stderr for filing");
        fs::write(capture_dir.join("rine.stdout"), &rine_capture.stdout_text)
            .expect("rine's raw stdout for filing");
        fs::write(capture_dir.join("rine.stderr"), &rine_capture.stderr_text)
            .expect("rine's raw stderr for filing");
        fs::write(
            capture_dir.join("rine.events.json"),
            serde_json::to_string_pretty(&rine_capture.events)
                .expect("the dev events serialize for filing"),
        )
        .expect("the dev event rows for filing");

        let report = CaseReport {
            case: name.clone(),
            status,
            wine_exit: wine_capture.exit_code,
            rine_exit: rine_capture.exit_code,
            exit_match,
            stdout_match,
            rine_dev_events: rine_capture.events.len(),
            diff_lines,
            capture_dir: capture_dir.display().to_string(),
        };
        if status != "pass" {
            diverged.push(name.clone());
        }
        reports.push(report);
    }

    let lane = LaneReport {
        format: "conformance-report-v1",
        cases: reports,
    };

    // The human summary: each case named with both engines' answers and any
    // diff lines.
    eprintln!("conformance lane: {} case(s)", lane.cases.len());
    for report in &lane.cases {
        eprintln!(
            "  {}: {}  wine exit {}  rine exit {}  dev events {}",
            report.case,
            report.status,
            exit_label(report.wine_exit),
            exit_label(report.rine_exit),
            report.rine_dev_events,
        );
        for row in &report.diff_lines {
            eprintln!(
                "    line {}: wine {:?} != rine {:?}",
                row.line, row.wine, row.rine
            );
        }
    }
    eprintln!(
        "  raw captures and report: {}",
        report_root.display()
    );

    // The report stays beside the raw captures under target/ for filing.
    fs::write(
        report_root.join("report.json"),
        serde_json::to_string_pretty(&lane).expect("the lane report serializes"),
    )
    .expect("the lane report for filing");

    assert!(
        diverged.is_empty(),
        "conformance cases diverge: {diverged:?} — see {}",
        report_root.join("report.json").display()
    );
}

#[test]
fn normalization_collapses_ids_clocks_and_pointers() {
    // Two engines' answers line up after the pass — the divergence pass the
    // case reports green on (issue #81).
    let wine = "probe start\npid: 332\ntid: 336\ntick: -1855056676\nregion: 0x7ffffe8f0000\ncmdline: 0x7ffffe321c70\nprobe end";
    let rine = "probe start\npid: 2593861\ntid: 2593861\ntick: 0\nregion: 0x715a21b4d000\ncmdline: 0x5de4ee9bab10\nprobe end";
    assert_eq!(normalize_capture(wine), normalize_capture(rine));
    assert_eq!(
        normalize_capture(wine),
        "probe start\npid: <id>\ntid: <id>\ntick: <clock>\nregion: 0xptr\ncmdline: 0xptr\nprobe end"
    );
}

#[test]
fn normalization_holds_answers_that_are_not_ids_clocks_or_pointers() {
    // Stable answer lines keep their values: only shaped answers collapse.
    assert_ne!(normalize_line("flag: 0"), normalize_line("flag: 1"));
    assert_ne!(normalize_line("pid: 1"), normalize_line("ppid: 1"));
    assert_eq!(normalize_line("pid: 1"), normalize_line("pid: 2"));
}

#[test]
fn diff_lines_name_both_engines_answers() {
    // The exit-code comparison rides the report, while stdout answers the
    // diff names line by line, both spellings side by side.
    let rows = diff_captures("keep\nwine says 1", "keep\nrine says 0");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].line, 2);
    assert_eq!(rows[0].wine, "wine says 1");
    assert_eq!(rows[0].rine, "rine says 0");
    // A missing line answers as a divergence too, naming which side fell short.
    let rows = diff_captures("one\ntwo", "one");
    assert_eq!(rows[0].line, 2);
    assert_eq!(rows[0].wine, "two");
    assert_eq!(rows[0].rine, "<no line>");
}
