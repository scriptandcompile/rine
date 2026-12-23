//! This integration target runs every built conformance case twice —
//! under `wine` once as the reference capture, then under rine through the
//! CLI process seam beside the dev socket — and diffs the captures it
//! collects (issue #81, roadmap R9a). The human summary names each case,
//! both engines' answers, and any diff lines; raw captures and
//! `report.json` stay under `target/conformance/` for filing.
//!
//! Divergences the known-divergence baseline covers — `conformance/
//! baseline/divergences.txt`, issue #82, roadmap R9b — are reported but do
//! not sink the lane, and the baseline is meant to retire as coverage
//! lands: dropping a baseline entry for a check site that still diverges
//! fails the lane, so coverage progress shows as a shrinking list. An
//! unbaselined divergence fails it with a message naming the case and the
//! check site; the boot-level report line names the exports the run crossed
//! with the maturity tags read from that run's rows.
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

use rine_channel::{DevEvent, DllSummary, ImportResolution, ImportResolutionKind};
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
/// one run never reuses another's prefix. `case_args` are the guest
/// arguments the case wants — empty for the synthetic cases, one test name
/// for the vendored Wine case (issue #83).
fn run_wine(wine: &Path, case: &Path, case_args: &[&str]) -> WineCapture {
    let prefix = common::unique_temp_dir("conformance-wineprefix");
    let mut cmd = Command::new(wine);
    cmd.arg(case);
    cmd.args(case_args);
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
            (false, Some(placeholder)) if i > 0 && is_number(token) => placeholder.to_string(),
            _ => token.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalizes a capture before the comparison (issue #81): pointer-shaped
/// answers, thread and process ids, and clock-dependent answers collapse.
fn normalize_capture(text: &str) -> String {
    text.lines()
        .map(normalize_line)
        .collect::<Vec<_>>()
        .join("\n")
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
                kind: "stdout/line",
                wine: wine.to_string(),
                rine: rine.to_string(),
            })
        })
        .collect()
}

#[derive(Serialize)]
struct DiffRow {
    line: usize,
    /// The diff pass's own check site spelling, before the baseline join.
    kind: &'static str,
    wine: String,
    rine: String,
}

/// One baseline entry: a known divergence, keyed by case and check site —
/// never by raw output text, so a wine upgrade keeps the entry matching and
/// does not reclassify it (issue #82, roadmap R9b).
#[derive(Debug, PartialEq)]
struct BaselineEntry {
    case: String,
    site: String,
}

impl BaselineEntry {
    /// How the human summary and the report name an entry: the same
    /// `<case>:<site>` spelling the failure message uses.
    fn label(&self) -> String {
        format!("{}:{}", self.case, self.site)
    }
}

/// The baseline file: one `<case> <check site>` entry per line, `#` comments
/// and blank lines skipped. The site spells `exit` for the exit-code pass or
/// `stdout/line-N` for the stdout pass.
fn parse_baseline(text: &str) -> Vec<BaselineEntry> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(case), Some(site), None) = (fields.next(), fields.next(), fields.next()) else {
            panic!("baseline entry names a case and a check site: {line}");
        };
        entries.push(BaselineEntry {
            case: case.to_string(),
            site: site.to_string(),
        });
    }
    entries
}

/// The known-divergence baseline the lane reports but does not fail on.
/// The file rides the harness; a missing file answers as no baseline at all,
/// so every divergence lands as the actionable new signal.
fn read_baseline(repo_root: &Path) -> Vec<BaselineEntry> {
    let path = repo_root.join("conformance/baseline/divergences.txt");
    fs::read_to_string(path)
        .map(|text| parse_baseline(&text))
        .unwrap_or_default()
}

/// The check sites one case's captures diverge at: `exit` beside the
/// exit-code pass, `stdout/line-N` beside each stdout line the diff names.
fn divergence_sites(exit_match: bool, diff_lines: &[DiffRow]) -> Vec<String> {
    let mut sites = Vec::new();
    if !exit_match {
        sites.push("exit".to_string());
    }
    sites.extend(diff_lines.iter().map(|row| row.site()));
    sites
}

impl DiffRow {
    /// The baseline spelling of the stdout pass's check site.
    fn site(&self) -> String {
        format!("{}-{}", self.kind, self.line)
    }
}

/// True when the baseline names a divergence at this case and check site.
fn baseline_covers(baseline: &[BaselineEntry], case: &str, site: &str) -> bool {
    baseline
        .iter()
        .any(|entry| entry.case == case && entry.site == site)
}

/// The divergence sites the baseline does not cover — the lane's actionable
/// signal, each named `<case>:<check site>` the way the failing message
/// names it (issue #82).
fn unbaselined_divergences(
    baseline: &[BaselineEntry],
    case: &str,
    sites: &[String],
) -> Vec<String> {
    sites
        .iter()
        .filter(|site| !baseline_covers(baseline, case, site))
        .map(|site| format!("{case}:{site}"))
        .collect()
}

/// Baseline entries naming a case that never ran: a typo or an entry left
/// behind by a gone case lands here, never in the ready-to-retire list —
/// a case that did not run answers nothing about its divergences.
fn unknown_baseline_entries(
    baseline: &[BaselineEntry],
    run_sites: &[(String, Vec<String>)],
) -> Vec<String> {
    baseline
        .iter()
        .filter(|entry| !run_sites.iter().any(|(case, _)| case == &entry.case))
        .map(|entry| entry.label())
        .collect()
}

/// Baseline entries answering no divergence at all for a case that ran:
/// coverage lands, the divergence goes, and the entry is ready to retire
/// so the baseline keeps shrinking (issue #82).
fn stale_baseline_entries(
    baseline: &[BaselineEntry],
    run_sites: &[(String, Vec<String>)],
) -> Vec<String> {
    baseline
        .iter()
        .filter(|entry| {
            run_sites.iter().any(|(case, _)| case == &entry.case)
                && !run_sites
                    .iter()
                    .any(|(case, sites)| case == &entry.case && sites.contains(&entry.site))
        })
        .map(|entry| entry.label())
        .collect()
}

/// The synthetic fallback-stub case (issue #82) rides the harness with a
/// run config of its own: `[dll] force_stub = ["gdi32.dll"]` puts the
/// case's one gdi32 import on the registry's fallback stub — the exception
/// `docs/standards.md` draws under "Fail loudly at import time" — and the
/// default `terminate` disposition leaves the rine side at a boot-level
/// exit-code divergence the baseline covers. The config rides beside the
/// case's captures under target/ for filing, and only this case sees it:
/// the other engines' runs answer built-in slots as always.
///
/// A config that arrives by flag leaves no per-app state to fall back on,
/// exactly as the `dll_force_stub` lane's staging tells, so the run names
/// `RINE_STATE_DIR` and `RINE_RUN_RECORD` destinations beside the captures
/// too — both stay out of the captures the diff compares.
fn forced_stub_config(capture_dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let path = capture_dir.join("fallback_stub.config.toml");
    fs::write(&path, "[dll]\nforce_stub = [\"gdi32.dll\"]\n")
        .expect("the forced-stub config lands beside the captures");
    let state_dir = capture_dir.join("state");
    fs::create_dir_all(&state_dir).expect("the run's state dir lands beside the captures");
    (path, state_dir, capture_dir.join("run-record.json"))
}

/// The exports the rine run crossed, named beside the maturity tags read
/// from that run's rows: the `ApiCall` rows carry the recording wrappers'
/// maturity tags (issue #34) — the `stubbed` tag is what the boot-level
/// report line names (issue #82) — and the loader's `ImportsResolved` rows
/// name the imports it bound onto the registry's fallback stub.
fn crossed_exports(events: &[DevEvent]) -> Vec<String> {
    let mut named = Vec::new();
    for event in events {
        match event {
            DevEvent::ApiCall {
                dll,
                name,
                maturity,
                ..
            } if maturity != "implemented" => {
                named.push(format!("{dll}!{name} ({maturity} ApiCall)"));
            }
            DevEvent::ImportsResolved { summaries, .. } => {
                let summaries: &[DllSummary] = summaries;
                for dll in summaries {
                    let imports: &[ImportResolution] = &dll.imports;
                    for import in imports {
                        let tag = match import.kind {
                            ImportResolutionKind::Implemented => continue,
                            ImportResolutionKind::Partial => "partial",
                            ImportResolutionKind::Stubbed => "stubbed",
                            ImportResolutionKind::Unimplemented => "unimplemented",
                        };
                        named.push(format!("{}!{} ({tag} import)", dll.dll_name, import.name));
                    }
                }
            }
            _ => {}
        }
    }
    named.sort();
    named.dedup();
    named
}

#[derive(Serialize)]
struct CaseReport {
    case: String,
    /// `pass` with no divergences, `baselined` when the baseline covers
    /// every divergence site, `divergence` when the baseline leaves one
    /// uncovered.
    status: &'static str,
    wine_exit: Option<i32>,
    rine_exit: Option<i32>,
    exit_match: bool,
    stdout_match: bool,
    /// The divergence sites the case diverges at, each with the baseline's
    /// answer beside it and — for the exit-code pass — the exports the run
    /// crossed with their maturity tags.
    divergences: Vec<DivergenceRow>,
    /// The rine run's `ApiCall` and other dev rows ride the capture; the
    /// filing human names the exports and maturity tags from them.
    rine_dev_events: usize,
    diff_lines: Vec<DiffRow>,
    capture_dir: String,
}

/// One divergence's report row: the check site, whether the baseline covers
/// it, and the exports crossed for the exit-code pass (issue #82).
#[derive(Serialize)]
struct DivergenceRow {
    site: String,
    kind: &'static str,
    baselined: bool,
    crosses: Vec<String>,
}

#[derive(Serialize)]
struct LaneReport {
    format: &'static str,
    cases: Vec<CaseReport>,
    /// Baseline entries ready to retire: the shrinking list coverage
    /// progress shows as (issue #82).
    stale_baseline_entries: Vec<String>,
    /// Baseline entries naming a case that never ran: typos and entries
    /// left behind by gone cases, kept apart from the ready-to-retire list
    /// because no run answered those sites at all (issue #82).
    unknown_baseline_entries: Vec<String>,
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

    let repo_root = common::workspace_root();
    let baseline = read_baseline(&repo_root);
    let report_root = repo_root.join("target/conformance");
    // Last run's captures for a removed or renamed case must not stay on
    // disk as if they belonged to a case the fresh report names.
    fs::remove_dir_all(&report_root).ok();
    fs::create_dir_all(&report_root).expect("the report dir under target/");

    let mut reports = Vec::new();
    // The actionable signal: every divergence site the baseline does not
    // cover, named `<case>:<check site>` for the failing message.
    let mut unbaselined: Vec<String> = Vec::new();
    // Every site the run saw, per case, for the stale-entry pass below.
    let mut run_sites: Vec<(String, Vec<String>)> = Vec::new();
    for (name, case) in &built {
        let capture_dir = report_root.join(name);
        fs::create_dir_all(&capture_dir).expect("the case's capture dir");
        // The synthetic fallback-stub case rides the harness with a run
        // config that forces one DLL onto the fallback stub (issue #82);
        // every other case runs without a config the way it always did.
        let flag_run = if name == "fallback_stub" {
            Some(forced_stub_config(&capture_dir))
        } else {
            None
        };
        // The vendored Wine case (issue #83) rides the framework main its
        // vendored `wine/test.h` carries: like every Wine-native test binary,
        // it takes its registered test name as a guest argument, and both
        // engines have to hear the same argv to answer the same lines.
        let case_args: &[&str] = if name == "wine_thread" {
            &["thread"]
        } else {
            &[]
        };
        let mut rine_args: Vec<&str> = case_args.to_vec();
        let mut rine_envs: Vec<(&str, &str)> = Vec::new();
        if let Some((config, state, record)) = &flag_run {
            rine_args.push("--config");
            rine_args.push(config.to_str().expect("a path that is plain UTF-8"));
            let state_dir = state.to_str().expect("a path that is plain UTF-8");
            let record_path = record.to_str().expect("a path that is plain UTF-8");
            rine_envs.push(("RINE_STATE_DIR", state_dir));
            rine_envs.push(("RINE_RUN_RECORD", record_path));
        }
        let wine_capture = run_wine(&wine, case, case_args);
        let rine_capture = common::run_captured_path(case, &rine_args, &rine_envs);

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
        // The case's divergence sites: `exit` beside the exit-code pass,
        // `stdout/line-N` beside each stdout line the diff names. The
        // baseline's answer decides the case's status: a baselined
        // divergence reports and passes, an unbaselined one fails the lane
        // (issue #82) — and one diverging case stays one case's problem, so
        // every other case still reports beside it.
        let sites = divergence_sites(exit_match, &diff_lines);
        let crossed = crossed_exports(&rine_capture.events);
        let divergences: Vec<DivergenceRow> = sites
            .iter()
            .map(|site| DivergenceRow {
                baselined: baseline_covers(&baseline, name, site),
                site: site.clone(),
                kind: if *site == "exit" {
                    "exit-code"
                } else {
                    "stdout"
                },
                // The boot-level line names the exports the run crossed,
                // maturity tags and apart.
                crosses: if *site == "exit" {
                    crossed.clone()
                } else {
                    Vec::new()
                },
            })
            .collect();
        let status = if sites.is_empty() {
            "pass"
        } else if divergences.iter().all(|row| row.baselined) {
            "baselined"
        } else {
            "divergence"
        };
        unbaselined.extend(unbaselined_divergences(&baseline, name, &sites));
        run_sites.push((name.clone(), sites));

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
            divergences,
            rine_dev_events: rine_capture.events.len(),
            diff_lines,
            capture_dir: capture_dir.display().to_string(),
        };
        reports.push(report);
    }

    let stale = stale_baseline_entries(&baseline, &run_sites);
    let unknown = unknown_baseline_entries(&baseline, &run_sites);
    let lane = LaneReport {
        format: "conformance-report-v2",
        cases: reports,
        stale_baseline_entries: stale,
        unknown_baseline_entries: unknown,
    };

    // The human summary: each case named with both engines' answers and any
    // divergence lines, baselined or not, beside the exports a boot-level
    // divergence crosses.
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
        for row in &report.divergences {
            let baselined = if row.baselined {
                "baselined"
            } else {
                "UNBASELINED"
            };
            let mut line = format!("    {baselined} {} ", row.site);
            if row.kind == "exit-code" {
                line.push_str(&format!(
                    "(wine exit {}, rine exit {})",
                    exit_label(report.wine_exit),
                    exit_label(report.rine_exit),
                ));
            } else {
                line.push_str("(stdout line differs)");
            }
            if !row.crosses.is_empty() {
                line.push_str(" crosses: ");
                line.push_str(&row.crosses.join(", "));
            }
            eprintln!("{line}");
        }
        for row in &report.diff_lines {
            eprintln!(
                "    line {}: wine {:?} != rine {:?}",
                row.line, row.wine, row.rine
            );
        }
    }
    if lane.stale_baseline_entries.is_empty() {
        eprintln!("  baseline entries ready to retire: none");
    } else {
        eprintln!(
            "  baseline entries ready to retire: {}",
            lane.stale_baseline_entries.join(", ")
        );
    }
    if !lane.unknown_baseline_entries.is_empty() {
        eprintln!(
            "  baseline entries naming a case that never ran: {}",
            lane.unknown_baseline_entries.join(", ")
        );
    }
    eprintln!("  raw captures and report: {}", report_root.display());

    // The report stays beside the raw captures under target/ for filing.
    fs::write(
        report_root.join("report.json"),
        serde_json::to_string_pretty(&lane).expect("the lane report serializes"),
    )
    .expect("the lane report for filing");

    assert!(
        unbaselined.is_empty(),
        "conformance divergences the baseline does not cover, failing the lane:\n  {}\nsee {}",
        unbaselined.join("\n  "),
        report_root.join("report.json").display(),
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
    // The engine-answer case rides this half of the pass: an `answer:` key
    // keeps the value the baseline then names a divergence for (issue #82).
    assert_ne!(normalize_line("flag: 0"), normalize_line("flag: 1"));
    assert_ne!(normalize_line("pid: 1"), normalize_line("ppid: 1"));
    assert_eq!(normalize_line("pid: 1"), normalize_line("pid: 2"));
    assert_ne!(
        normalize_line("answer: 308986927"),
        normalize_line("answer: 104")
    );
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

#[test]
fn baseline_file_lists_divergences_per_case_and_check_site() {
    // The baseline of known divergences (issue #82): one entry per line,
    // keyed by case and check site, never by raw output text.
    let text = "\
# conformance baseline of known divergences.
engine_answer stdout/line-2
fallback_stub exit

# a blank line above and comments carry no entry
";
    assert_eq!(
        parse_baseline(text),
        vec![
            BaselineEntry {
                case: "engine_answer".to_string(),
                site: "stdout/line-2".to_string(),
            },
            BaselineEntry {
                case: "fallback_stub".to_string(),
                site: "exit".to_string(),
            },
        ],
    );
}

#[test]
fn a_baselined_divergence_reports_and_passes_while_an_unbaselined_fails() {
    // The classification the lane reports against: a divergence at a site
    // the baseline names is reported and the lane passes; a site the
    // baseline does not name fails the lane, the failing message naming
    // the case and the check site (issue #82).
    let sites = divergence_sites(
        false,
        &[DiffRow {
            line: 2,
            kind: "stdout/line",
            wine: "answer: 1".into(),
            rine: "answer: 0".into(),
        }],
    );
    assert_eq!(sites, ["exit", "stdout/line-2"]);
    let baseline = parse_baseline("engine_answer stdout/line-2\n");
    let unbaselined = unbaselined_divergences(&baseline, "engine_answer", &sites);
    assert_eq!(unbaselined, ["engine_answer:exit".to_string()]);
    let baseline = parse_baseline("engine_answer stdout/line-2\nengine_answer exit\n");
    assert!(unbaselined_divergences(&baseline, "engine_answer", &sites).is_empty());
}

#[test]
fn dropping_a_baseline_entry_for_a_still_diverging_site_fails_the_lane() {
    // Coverage progress is a shrinking list, but an entry cannot go while
    // its divergence still lives: the lane fails with the case and the
    // check site named (issue #82).
    let sites = divergence_sites(false, &[]);
    assert_eq!(sites, ["exit"]);
    let baseline = parse_baseline("fallback_stub exit\n");
    assert!(unbaselined_divergences(&baseline, "fallback_stub", &sites).is_empty());
    // The entry dropped: the divergence is new signal again, named by case
    // and site.
    let dropped = parse_baseline("# the fallback_stub entry retires with the coverage work\n");
    assert_eq!(
        unbaselined_divergences(&dropped, "fallback_stub", &sites),
        ["fallback_stub:exit".to_string()],
    );
}

#[test]
fn a_baseline_entry_answering_no_divergence_is_ready_to_retire() {
    // The coverage fix lands: the site stops diverging, and the entry shows
    // up ready to retire — the report's shrinking list (issue #82).
    let baseline = parse_baseline("engine_answer stdout/line-2\nengine_answer exit\n");
    let run_sites = vec![(
        "engine_answer".to_string(),
        vec!["stdout/line-2".to_string()],
    )];
    assert_eq!(
        stale_baseline_entries(&baseline, &run_sites),
        ["engine_answer:exit".to_string()],
    );
    // An entry naming a case that never ran answers the stale list with
    // nothing: a typo or a gone case surfaces beside the summary, kept
    // apart from the ready-to-retire list because no run answered its site.
    assert!(stale_baseline_entries(&baseline, &[]).is_empty());
    assert_eq!(
        unknown_baseline_entries(&baseline, &[]).len(),
        2,
        "both entries name a case that never ran",
    );
}

#[test]
fn the_exit_divergence_line_names_exports_crossed_with_maturity_tags() {
    // The boot-level report line (issue #82): the exports the run crossed,
    // maturity tags read from its rows — the wrapper's `stubbed` ApiCall
    // row beside the loader's fallback-bound import row. A `stubbed`-tagged
    // case calls one registered stubbed export and one fallback-bound
    // import, so the line names both apart.
    let kernel32_imports = |imports: Vec<ImportResolution>| DllSummary {
        dll_name: "kernel32.dll".to_string(),
        delay_load: false,
        resolved: 1,
        partial: 0,
        stubbed: 0,
        unimplemented: 1,
        imports,
    };
    let events = vec![
        DevEvent::ApiCall {
            dll: "kernel32.dll".to_string(),
            name: "GetDateFormatA".to_string(),
            maturity: "stubbed".to_string(),
            args: Vec::new(),
            retval: Some(0),
            thread_id: 1,
        },
        DevEvent::ApiCall {
            dll: "kernel32.dll".to_string(),
            name: "GetCurrentProcessId".to_string(),
            maturity: "implemented".to_string(),
            args: Vec::new(),
            retval: Some(1),
            thread_id: 1,
        },
        DevEvent::ImportsResolved {
            summaries: vec![kernel32_imports(vec![
                ImportResolution {
                    name: "GetCurrentProcessId".to_string(),
                    kind: ImportResolutionKind::Implemented,
                },
                ImportResolution {
                    name: "GetUserGeoID".to_string(),
                    kind: ImportResolutionKind::Unimplemented,
                },
            ])],
            total_resolved: 1,
            total_partial: 0,
            total_stubbed: 0,
            total_unimplemented: 1,
        },
    ];
    assert_eq!(
        crossed_exports(&events),
        [
            "kernel32.dll!GetDateFormatA (stubbed ApiCall)".to_string(),
            "kernel32.dll!GetUserGeoID (unimplemented import)".to_string(),
        ],
    );
}

#[test]
fn an_unbaselined_case_keeps_every_other_case_reporting() {
    // Case-level granularity (issue #82): one diverging case never sinks
    // the lane for the others — every other case keeps its report row and
    // its own status beside the failure.
    let baseline = parse_baseline("engine_answer stdout/line-2\nfallback_stub exit\n");
    let mut statuses = Vec::new();
    let mut unbaselined_all: Vec<String> = Vec::new();
    for (case, sites) in [
        ("engine_answer", vec!["stdout/line-2".to_string()]),
        ("probe", Vec::new()),
        ("fallback_stub", vec!["exit".to_string()]),
        ("late_provider", vec!["stdout/line-7".to_string()]),
    ] {
        let unbaselined = unbaselined_divergences(&baseline, case, &sites);
        unbaselined_all.extend(unbaselined.iter().cloned());
        statuses.push(if sites.is_empty() {
            "pass"
        } else if unbaselined.is_empty() {
            "baselined"
        } else {
            "divergence"
        });
    }
    // The three baselined lanes keep their report rows beside the one new
    // divergence, and the failing message names the case and the check site.
    assert_eq!(statuses, ["baselined", "pass", "baselined", "divergence"]);
    assert_eq!(unbaselined_all, ["late_provider:stdout/line-7".to_string()]);
}
