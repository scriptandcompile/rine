//! This integration target runs every built conformance case twice —
//! under `wine` once as the reference capture, then under rine beside the
//! dev socket — and diffs the captures it collects (issue #81, roadmap
//! R9a). The same case sources build under both arches (issue #95,
//! roadmap R9e): the x64 guests ride the launcher through the CLI process
//! seam, and the x86 guests ride it through the **helper runtime**. Its
//! `ApiCall` rows stream back over the dev socket's follow-up stream,
//! beside the run record, exactly as the x64 capture's do.
//!
//! The human summary names each case, both engines' answers, and any
//! diff lines; the machine-readable report
//! and the raw captures kept beside it are the `RINE_CONFORMANCE_REPORT`
//! knob's own artifacts — set it to a path and the lane writes its report
//! there, each case entry carrying both engines' exit codes, the capture
//! paths, the normalized diff lines, and the run's trace rows keyed by the
//! baseline's case-plus-check-site keys (issue #84, roadmap R9d).
//!
//! Divergences the known-divergence baseline covers — `conformance/
//! baseline/divergences.txt`, issue #82, roadmap R9b — are reported but do
//! not sink the lane, and the baseline is meant to retire as coverage
//! lands: dropping a baseline entry for a check site that still diverges
//! fails the lane, so coverage progress shows as a shrinking list. An
//! unbaselined divergence fails it with a message naming the case and the
//! check site; the boot-level report line names the exports the run crossed
//! with the maturity tags read from that run's rows. The ready-to-retire
//! rows land per arch (issue #95), so one arch's divergence never hides
//! the other arch's retirement.
//!
//! The lane skips when `wine` is absent from `PATH` and when the
//! conformance binaries were never built — the optional-prerequisite skip
//! story the x86 helper lane already tells. Run it with `--nocapture` to
//! see the summary of a passing lane:
//!
//! ```text
//! cargo test -p rine --test conformance -- --nocapture
//! ```
//!
//! Filing from the machine report asks for the knob (issue #84):
//!
//! ```text
//! RINE_CONFORMANCE_REPORT=$PWD/target/conformance/report.json \
//!     cargo test -p rine --test conformance
//! ```

// The differential lane reuses the integration lanes' process-seam and
// dev-socket helpers; its unused halves of that module stay silent here.
#[allow(dead_code)]
#[path = "integration/common.rs"]
mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use std::ffi::OsStr;

use rine_channel::{DevEvent, DllSummary, ImportResolution, ImportResolutionKind};
use serde::Serialize;

/// The knob naming the machine report's path (issue #84): set to a path,
/// the lane writes its JSON report there and keeps the raw captures beside
/// it. Unset or empty, no report file is written at all — the human
/// summary stands alone. The value names the report file's path verbatim,
/// so a relative destination means the cargo test directory.
const REPORT_ENV: &str = "RINE_CONFORMANCE_REPORT";

/// The report destination the knob names: an empty value counts as unset,
/// and every other value is the report file's path verbatim.
fn report_destination(raw: Option<&OsStr>) -> Option<PathBuf> {
    raw.filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// Every built conformance guest binary for one arch, by case name. The
/// build script discovers cases from sources, so the lane discovers them
/// from build outputs: a new case source cannot land half-wired, silently
/// never run (issue #95, roadmap R9e: the same case sources build under
/// both arches, so the lane discovers each arch's dir).
fn built_cases(arch: &str) -> Vec<(String, PathBuf)> {
    let bin_dir = common::workspace_root().join("conformance/bin").join(arch);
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

/// True when a token spells the `wine` test framework's own debug banner
/// prefix (`%04x:channel:` — a pid, an environmental answer the vendored
/// `test.h` prints ahead of its silencing and tally lines): name it so the
/// framework lines beside it compare.
fn is_debug_banner_prefix(token: &str) -> bool {
    let Some(hex) = token.strip_suffix(":thread:") else {
        return false;
    };
    !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// True when a token spells an elapsed-time answer (`12ms`, `25ms`) — a
/// clock-shaped answer the case source reads off its own host, so that a
/// `wine` run on a busy machine and a rine run answer different counts.
fn is_elapsed_token(token: &str) -> bool {
    let Some(digits) = token.strip_suffix("ms") else {
        return false;
    };
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// Collapses one capture line: every pointer-shaped token to `0xptr`, and
/// every number behind an id or clock key to `<id>`/`<clock>`, so the diff
/// reports semantic divergence rather than engine noise. The `wine` test
/// framework's own banner prefix (`%04x:channel:`) names its process id,
/// and every elapsed-time token names its host clock; both collapse beside
/// the ids and clocks above.
fn normalize_line(line: &str) -> String {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let collapse = tokens.first().copied().and_then(keyed_collapse);
    let banner = tokens
        .first()
        .is_some_and(|token| is_debug_banner_prefix(token));
    tokens
        .iter()
        .enumerate()
        .map(|(i, token)| match (is_pointer_shaped(token), collapse) {
            (true, _) => "0xptr".to_string(),
            (false, Some(placeholder)) if i > 0 && is_number(token) => placeholder.to_string(),
            _ if banner && i == 0 => "<id>:thread:".to_string(),
            _ if is_elapsed_token(token) => "<elapsed>ms".to_string(),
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
        // An entry reads `<case> <check site>`, or `<case> <arch> <check
        // site>` when the check site belongs to one arch's run: the two
        // arches print the same case's captures differently (issue #95),
        // and an arch entry never rides on the other arch's answer.
        let (case, site) = match (fields.next(), fields.next(), fields.next()) {
            (Some(case), Some(site), None) => (case.to_string(), site.to_string()),
            (Some(case), Some(arch @ ("x64" | "x86")), Some(site)) => {
                (case.to_string(), format!("{arch} {site}"))
            }
            _ => panic!("baseline entry names a case and a check site: {line}"),
        };
        entries.push(BaselineEntry { case, site });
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
fn divergence_sites(arch: &str, exit_match: bool, diff_lines: &[DiffRow]) -> Vec<String> {
    let mut sites = Vec::new();
    if !exit_match {
        sites.push(format!("{arch} exit"));
    }
    sites.extend(
        diff_lines
            .iter()
            .map(|row| format!("{arch} {}", row.site())),
    );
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

/// One arch group of the summary's ready-to-retire baseline rows (issue
/// #95): an x86 run's retirement at a baseline key never rides behind the
/// x64 run's divergence at that key.
#[derive(Serialize)]
struct ReadyToRetireRows {
    arch: &'static str,
    entries: Vec<String>,
}

/// One arch's divergence sites, its case names mapped to the sites that
/// arch's runs printed — the shape the ready-to-retire pass consumes and
/// the lane collects per arch (issue #95).
type CaseSites = Vec<(String, Vec<String>)>;

/// The ready-to-retire groups, one per arch whose cases the lane ran. The
/// stale pass runs per arch, so one arch's divergence never hides the
/// other arch's retirement behind it (issue #95, roadmap R9e); an arch
/// that ran no cases — binaries never built, helper never staged — answers
/// no group of its own.
fn ready_to_retire_rows(
    baseline: &[BaselineEntry],
    sites_by_arch: &[(&'static str, &CaseSites)],
) -> Vec<ReadyToRetireRows> {
    sites_by_arch
        .iter()
        .map(|(arch, sites)| ReadyToRetireRows {
            arch,
            entries: stale_baseline_entries(baseline, sites, arch),
        })
        .collect()
}

/// The dir one case's captures ride beside the report: both arches build
/// the same case sources, so the x86 dir carries the arch beside the
/// case's own name, keeping the two runs' captures apart (issue #95). The
/// x64 dir keeps the spelling the lane always used.
fn capture_dir_name(arch: &str, case: &str) -> String {
    if arch == "x64" {
        case.to_string()
    } else {
        format!("{case}.{arch}")
    }
}

/// The report's divergence rows for one case: one per divergence site,
/// keyed `<case>:<check site>` the way the baseline spells its entries, so
/// a filed coverage bug and the baseline entry line up on the same key
/// (issue #84). The exit-code row names the exports the run crossed; a
/// stdout row crosses nothing of its own.
fn divergence_rows(
    baseline: &[BaselineEntry],
    case: &str,
    sites: &[String],
    crossed: &[String],
) -> Vec<DivergenceRow> {
    sites
        .iter()
        .map(|site| {
            // The site spells `x64 exit` / `x86 stdout/line-N` for one
            // arch's run (issue #95): the row kind and the crossed exports
            // hang on the check site, not on the arch that ran it.
            let site_name = match site
                .strip_prefix("x64 ")
                .or_else(|| site.strip_prefix("x86 "))
            {
                Some(rest) => rest,
                None => site.as_str(),
            };
            DivergenceRow {
                baselined: baseline_covers(baseline, case, site),
                key: format!("{case}:{site}"),
                kind: if site_name == "exit" {
                    "exit-code"
                } else {
                    "stdout"
                },
                crosses: if site_name == "exit" {
                    crossed.to_vec()
                } else {
                    Vec::new()
                },
            }
        })
        .collect()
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
/// a case that did not run answers nothing about its divergences. Both
/// arches build every case, so a case that ran on one arch ran (issue
/// #95): the names come from every arch the lane ran.
fn unknown_baseline_entries(baseline: &[BaselineEntry], ran_cases: &[String]) -> Vec<String> {
    baseline
        .iter()
        .filter(|entry| !ran_cases.contains(&entry.case))
        .map(|entry| entry.label())
        .collect()
}

/// Baseline entries answering no divergence at all for a case that ran:
/// coverage lands, the divergence goes, and the entry is ready to retire
/// so the baseline keeps shrinking (issue #82). An entry keyed to one arch
/// (issue #95) only retires when checked against that arch's run: the
/// other arch's answer never hides it, and an arch-less entry retires only
/// when no arch's run carries the site any more.
fn stale_baseline_entries(
    baseline: &[BaselineEntry],
    run_sites: &[(String, Vec<String>)],
    arch: &str,
) -> Vec<String> {
    baseline
        .iter()
        .filter(|entry| {
            // The other arch's entry: not this arch's business, retired
            // or not (issue #95).
            let entry_arch = entry
                .site
                .split_once(' ')
                .and_then(|(head, _)| matches!(head, "x64" | "x86").then_some(head));
            if entry_arch.is_some() && entry_arch != Some(arch) {
                return false;
            }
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

/// The rine run's trace rows, in the order the dev socket streamed them:
/// every `ApiCall` row the recording wrappers carried — the implemented,
/// partial and stubbed lanes alike — beside the loader's rows binding
/// imports onto stub lanes, where the fallback stub counts as the
/// `stubbed` row for a config-forced DLL (issue #61) and an
/// `unimplemented` row marks an import nothing bound at all. A
/// fully-resolved import binding explains no divergence and stays out; the
/// fallback stub records no call of its own, so its row carries no thread
/// and no answer. A filed coverage bug names the exports it needs from
/// these rows without a re-run (issue #84, roadmap R9d).
fn trace_rows(events: &[DevEvent]) -> Vec<TraceRow> {
    let mut rows = Vec::new();
    for event in events {
        match event {
            DevEvent::ApiCall {
                dll,
                name,
                maturity,
                retval,
                thread_id,
                ..
            } => {
                rows.push(TraceRow {
                    kind: "api-call",
                    dll: dll.clone(),
                    name: name.clone(),
                    maturity: maturity.clone(),
                    retval: *retval,
                    thread_id: Some(*thread_id),
                });
            }
            DevEvent::ImportsResolved { summaries, .. } => {
                let summaries: &[DllSummary] = summaries;
                for dll in summaries {
                    let imports: &[ImportResolution] = &dll.imports;
                    for import in imports {
                        let maturity = match import.kind {
                            ImportResolutionKind::Implemented => continue,
                            ImportResolutionKind::Partial => "partial".to_string(),
                            ImportResolutionKind::Stubbed => "stubbed".to_string(),
                            ImportResolutionKind::Unimplemented => "unimplemented".to_string(),
                        };
                        rows.push(TraceRow {
                            kind: "import-binding",
                            dll: dll.dll_name.clone(),
                            name: import.name.clone(),
                            maturity,
                            retval: None,
                            thread_id: None,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    rows
}

#[derive(Serialize)]
struct CaseReport {
    case: String,
    /// The arch the case's built guest carried (issue #95, roadmap R9e):
    /// the same case sources feed both arches, so a case reports once per
    /// arch the lane ran. The x86 entry reads its `ApiCall` rows from the
    /// helper runtime's follow-up stream, where the launcher folds the
    /// helper's rows onto the same dev socket; the x64 entry's rows ride
    /// the run's own socket.
    arch: &'static str,
    /// `pass` with no divergences, `baselined` when the baseline covers
    /// every divergence site, `divergence` when the baseline leaves one
    /// uncovered.
    status: &'static str,
    wine_exit: Option<i32>,
    rine_exit: Option<i32>,
    exit_match: bool,
    stdout_match: bool,
    /// The divergence sites the case diverges at, each keyed by the
    /// baseline's `<case>:<check site>` key so a filed coverage bug and its
    /// baseline entry line up — and with the exports the run crossed beside
    /// the exit-code pass (issue #82).
    divergences: Vec<DivergenceRow>,
    /// The rine run's trace rows — the `ApiCall` rows every maturity lane
    /// the recording wrappers carried, beside the fallback-stub bindings —
    /// kept beside the divergences they explain (issue #84, roadmap R9d).
    trace_rows: Vec<TraceRow>,
    /// The raw captures the lane keeps on disk beside the report, named for
    /// a filed coverage bug to quote (issue #84).
    captures: CaptureFiles,
    /// The rine run's `ApiCall` and other dev rows ride the capture; the
    /// filing human names the exports and maturity tags from them.
    rine_dev_events: usize,
    diff_lines: Vec<DiffRow>,
}

/// One divergence's report row: the baseline's case-plus-check-site key,
/// whether the baseline covers it, and the exports crossed for the
/// exit-code pass (issues #82 and #84).
#[derive(Serialize)]
struct DivergenceRow {
    key: String,
    kind: &'static str,
    baselined: bool,
    crosses: Vec<String>,
}

/// One trace row of the run the report files beside its case: an `ApiCall`
/// row as the recording wrapper carried it — every maturity lane, in run
/// order — beside the loader's rows binding imports onto stub lanes, where
/// the registry counts a config-forced DLL's fallback stub as the
/// `stubbed` row and an `unimplemented` row marks an import nothing bound
/// at all (issue #84, roadmap R9d).
#[derive(Serialize)]
struct TraceRow {
    kind: &'static str,
    dll: String,
    name: String,
    maturity: String,
    /// The wrapper's answer, or none for a diverging wrapper; the fallback
    /// stub records no call of its own, so its row answers none at all.
    retval: Option<u64>,
    /// The thread the wrapper stamped; the fallback-stub row, no wrapper
    /// ever carried one, answers nothing.
    thread_id: Option<u32>,
}

/// The raw captures the lane writes to disk beside the report it quotes
/// them, plus the run config the fallback-stub case turns its divergence
/// on with (issue #84).
#[derive(Serialize)]
struct CaptureFiles {
    wine_stdout: String,
    wine_stderr: String,
    rine_stdout: String,
    rine_stderr: String,
    rine_events: String,
    force_stub_config: Option<String>,
}

/// Names one case's capture files beside the report.
fn capture_files(capture_dir: &Path, force_stub_config: Option<&Path>) -> CaptureFiles {
    CaptureFiles {
        wine_stdout: capture_dir.join("wine.stdout").display().to_string(),
        wine_stderr: capture_dir.join("wine.stderr").display().to_string(),
        rine_stdout: capture_dir.join("rine.stdout").display().to_string(),
        rine_stderr: capture_dir.join("rine.stderr").display().to_string(),
        rine_events: capture_dir.join("rine.events.json").display().to_string(),
        force_stub_config: force_stub_config.map(|path| path.display().to_string()),
    }
}

#[derive(Serialize)]
struct LaneReport {
    format: &'static str,
    cases: Vec<CaseReport>,
    /// Baseline entries ready to retire, per arch whose cases ran: the
    /// shrinking list coverage progress shows as (issue #82). The rows
    /// land per arch (issue #95) so one arch's divergence never hides the
    /// other arch's retirement.
    stale_baseline_entries: Vec<ReadyToRetireRows>,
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
    // Every arch's built cases the build staged: x64 guests ride the
    // launcher through the CLI process seam, and the x86 guests ride it
    // through the helper runtime (issue #95, roadmap R9e). An arch whose
    // guests were never built — or whose helper the host never staged —
    // tells the same optional-prerequisite skip `wine`'s absence tells.
    let x64 = built_cases("x64");
    let x86_built = built_cases("x86");
    let wine = wine_on_path();
    if wine.is_none() {
        eprintln!("conformance lane: no `wine` on PATH — the whole lane skips.");
    }
    if x64.is_empty() && x86_built.is_empty() {
        eprintln!(
            "conformance lane: no built conformance binaries — run `conformance/build.sh` first."
        );
    }
    let Some(wine) = wine else { return };
    if x64.is_empty() && x86_built.is_empty() {
        return;
    }

    struct ArchRuns {
        arch: &'static str,
        cases: Vec<(String, PathBuf)>,
        /// The envs the rine side needs to dispatch the guests to their
        /// engine — the helper runtime for x86 guests, nothing for x64.
        helper_env: Option<(&'static str, String)>,
    }
    let mut arches: Vec<ArchRuns> = Vec::new();
    if !x64.is_empty() {
        arches.push(ArchRuns {
            arch: "x64",
            cases: x64,
            helper_env: None,
        });
    }
    if x86_built.is_empty() {
        eprintln!(
            "conformance lane: no built x86 conformance binaries — the x86 cases skip; \
             install the i686 MinGW toolchain and rerun `conformance/build.sh` to run them."
        );
    } else if let Some(helper) = common::x86_helper() {
        arches.push(ArchRuns {
            arch: "x86",
            cases: x86_built,
            helper_env: Some(("RINE_RINE32_HELPER", helper.to_string_lossy().into_owned())),
        });
    } else {
        eprintln!(
            "conformance lane: the x86 cases are built but the helper runtime never was — \
             the x86 cases skip; run `scripts/build-rine.sh` to stage it."
        );
    }

    let repo_root = common::workspace_root();
    let baseline = read_baseline(&repo_root);
    // The machine report and the raw captures it names are the report
    // knob's own artifacts (issue #84): with no path named, no report
    // file is written at all and the human summary stands alone. The
    // per-case capture dirs — and the fallback-stub case's run config,
    // state dir and run-record destinations — land beside the report,
    // so a filed coverage bug can name the knob its divergence turns on.
    // With no report destination, that run config stages in a scratch dir
    // no report ever quotes.
    let report_path = report_destination(std::env::var_os(REPORT_ENV).as_deref());
    let artifact_root = match &report_path {
        Some(path) => {
            let dir = path
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::create_dir_all(dir).expect("the report dir named by the knob");
            dir.to_path_buf()
        }
        None => common::unique_temp_dir("conformance-scratch"),
    };
    let files_kept = report_path.is_some();

    let mut reports = Vec::new();
    // The actionable signal: every divergence site the baseline does not
    // cover, named `<case>:<check site>` for the failing message.
    let mut unbaselined: Vec<String> = Vec::new();
    // Every site the run saw, per arch and case, for the ready-to-retire
    // pass below (issue #95: the summary reports the rows per arch, never
    // pooled across the engines).
    let mut sites_by_arch: Vec<(&'static str, CaseSites)> = Vec::new();
    // Every case the lane ran, on any arch, for the never-ran pass.
    let mut ran_cases: Vec<String> = Vec::new();
    for arch in &arches {
        let arch_cases = &arch.cases;
        let mut arch_sites: CaseSites = Vec::new();
        for (name, case) in arch_cases {
            let capture_dir = artifact_root.join(capture_dir_name(arch.arch, name));
            // Last run's captures for this case must not stay on disk behind a
            // fresh report's paths — the run config stages beside them too.
            // Only this case's dir gets wiped: the knob's directory may name
            // anything, so wiping it whole could delete files the knob's owner
            // keeps there; a removed case's stale dir is the lesser evil.
            fs::remove_dir_all(&capture_dir).ok();
            fs::create_dir_all(&capture_dir).expect("the case's capture dir");
            // The synthetic fallback-stub case rides the harness with a run
            // config that forces one DLL onto the fallback stub (issue #82);
            // every other case runs without a config the way it always did.
            let flag_run = if name == "fallback_stub" {
                Some(forced_stub_config(&capture_dir))
            } else {
                None
            };
            // The vendored Wine cases (issue #83, roadmap R9c, then issue #97,
            // roadmap R9g) ride the framework main their vendored `wine/test.h`
            // carries: like every Wine-native test binary, each takes its
            // registered test name as a guest argument, and both engines have
            // to hear the same argv to answer the same lines. The exe is named
            // for the port, so the name past the `wine_` prefix is the test the
            // framework main runs: `wine_thread` runs `thread`, `wine_power`
            // runs `power`.
            let mut wine_case: Vec<&str> = Vec::new();
            if let Some(test) = name.strip_prefix("wine_") {
                wine_case.push(test);
            }
            let case_args: &[&str] = &wine_case;
            let mut rine_args: Vec<&str> = case_args.to_vec();
            let mut rine_envs: Vec<(&str, &str)> = Vec::new();
            // The thread port's captures agree with wine's across the whole
            // tally (issue #112): the wine leg really runs under wine, and the
            // rine leg declares the platform through the port test.h's
            // `GetEnvironmentVariableA("WINETEST_PLATFORM")` probe, so
            // `todo_wine`, `broken()` and `win_skip` behave the same on both
            // legs. The allowlist knob lifts the launcher's value into the
            // guest's environment lane (issue #68). The power port keeps its
            // pin without the variable.
            if name.starts_with("wine_thread") {
                rine_envs.push(("WINETEST_PLATFORM", "wine"));
                rine_envs.push(("RINE_GUEST_ENV_HOST_ALLOWLIST", "WINETEST_PLATFORM"));
            }
            // An x86 guest's dispatch target rides beside the run (issue #95):
            // the launcher routes PE32 guests to the staged helper runtime.
            if let Some((helper_env, dest)) = &arch.helper_env {
                rine_envs.push((*helper_env, dest.as_str()));
            }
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
            let sites = divergence_sites(arch.arch, exit_match, &diff_lines);
            let crossed = crossed_exports(&rine_capture.events);
            let divergences = divergence_rows(&baseline, name, &sites, &crossed);
            let status = if sites.is_empty() {
                "pass"
            } else if divergences.iter().all(|row| row.baselined) {
                "baselined"
            } else {
                "divergence"
            };
            unbaselined.extend(unbaselined_divergences(&baseline, name, &sites));
            arch_sites.push((name.clone(), sites));
            ran_cases.push(name.clone());

            // The raw captures stay on disk beside the report only when the
            // report itself lands: without a destination the summary alone
            // answers the filer (issue #84).
            if files_kept {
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
            }

            let report = CaseReport {
                case: name.clone(),
                arch: arch.arch,
                status,
                wine_exit: wine_capture.exit_code,
                rine_exit: rine_capture.exit_code,
                exit_match,
                stdout_match,
                divergences,
                trace_rows: trace_rows(&rine_capture.events),
                captures: capture_files(
                    &capture_dir,
                    flag_run.as_ref().map(|(config, _, _)| config.as_path()),
                ),
                rine_dev_events: rine_capture.events.len(),
                diff_lines,
            };
            reports.push(report);
        }
        sites_by_arch.push((arch.arch, arch_sites));
    }

    let by_arch: Vec<(&'static str, &CaseSites)> = sites_by_arch
        .iter()
        .map(|(arch, sites)| (*arch, sites))
        .collect();
    let stale = ready_to_retire_rows(&baseline, &by_arch);
    ran_cases.sort();
    ran_cases.dedup();
    let unknown = unknown_baseline_entries(&baseline, &ran_cases);
    let lane = LaneReport {
        format: "conformance-report-v4",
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
            "  {} [{}]: {}  wine exit {}  rine exit {}  dev events {}",
            report.case,
            report.arch,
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
            let mut line = format!("    {baselined} {} ", row.key);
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
    // The ready-to-retire rows land per arch (issue #95): an entry whose
    // site stopped diverging on one arch never hides behind the other
    // arch's still-diverging site.
    if lane.stale_baseline_entries.is_empty() {
        eprintln!("  baseline entries ready to retire: none");
    } else {
        for group in &lane.stale_baseline_entries {
            let entries = if group.entries.is_empty() {
                "none".to_string()
            } else {
                group.entries.join(", ")
            };
            eprintln!(
                "  baseline entries ready to retire ({}): {}",
                group.arch, entries
            );
        }
    }
    if !lane.unknown_baseline_entries.is_empty() {
        eprintln!(
            "  baseline entries naming a case that never ran: {}",
            lane.unknown_baseline_entries.join(", ")
        );
    }
    // The machine report is the report knob's artifact: written beside the
    // raw captures it names only when the knob names a path, and the
    // human summary's own line says so when it does not (issue #84).
    let filing_hint = match &report_path {
        Some(path) => {
            eprintln!(
                "  raw captures beside the report: {}  report: {}",
                artifact_root.display(),
                path.display()
            );
            format!("see {}", path.display())
        }
        None => {
            eprintln!(
                "  machine report: unwritten — set {REPORT_ENV} to a path to write it beside the raw captures"
            );
            format!("set {REPORT_ENV} to a path and rerun to write the machine report")
        }
    };
    if let Some(path) = &report_path {
        fs::write(
            path,
            serde_json::to_string_pretty(&lane).expect("the lane report serializes"),
        )
        .expect("the lane report for filing");
    }

    // The same key can land from both arches' runs; the report's case
    // rows name the arch, the failing message names the key once.
    unbaselined.sort();
    unbaselined.dedup();
    assert!(
        unbaselined.is_empty(),
        "conformance divergences the baseline does not cover, failing the lane:\n  {}\n{filing_hint}",
        unbaselined.join("\n  "),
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
engine_answer x86 stdout/line-2
fallback_stub x64 exit

# a blank line above and comments carry no entry
";
    assert_eq!(
        parse_baseline(text),
        vec![
            BaselineEntry {
                case: "engine_answer".to_string(),
                site: "x86 stdout/line-2".to_string(),
            },
            BaselineEntry {
                case: "fallback_stub".to_string(),
                site: "x64 exit".to_string(),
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
        "x86",
        false,
        &[DiffRow {
            line: 2,
            kind: "stdout/line",
            wine: "answer: 1".into(),
            rine: "answer: 0".into(),
        }],
    );
    assert_eq!(sites, ["x86 exit", "x86 stdout/line-2"]);
    let baseline = parse_baseline("engine_answer x86 stdout/line-2\n");
    let unbaselined = unbaselined_divergences(&baseline, "engine_answer", &sites);
    assert_eq!(unbaselined, ["engine_answer:x86 exit".to_string()]);
    let baseline = parse_baseline("engine_answer x86 stdout/line-2\nengine_answer x86 exit\n");
    assert!(unbaselined_divergences(&baseline, "engine_answer", &sites).is_empty());
}

#[test]
fn dropping_a_baseline_entry_for_a_still_diverging_site_fails_the_lane() {
    // Coverage progress is a shrinking list, but an entry cannot go while
    // its divergence still lives: the lane fails with the case and the
    // check site named (issue #82).
    let sites = divergence_sites("x86", false, &[]);
    assert_eq!(sites, ["x86 exit"]);
    let baseline = parse_baseline("fallback_stub x86 exit\n");
    assert!(unbaselined_divergences(&baseline, "fallback_stub", &sites).is_empty());
    // The entry dropped: the divergence is new signal again, named by case
    // and site.
    let dropped = parse_baseline("# the fallback_stub entry retires with the coverage work\n");
    assert_eq!(
        unbaselined_divergences(&dropped, "fallback_stub", &sites),
        ["fallback_stub:x86 exit".to_string()],
    );
}

#[test]
fn a_baseline_entry_answering_no_divergence_is_ready_to_retire() {
    // The coverage fix lands: the site stops diverging, and the entry shows
    // up ready to retire — the report's shrinking list (issue #82).
    let baseline = parse_baseline("engine_answer x64 stdout/line-2\nengine_answer x64 exit\n");
    let run_sites = vec![(
        "engine_answer".to_string(),
        vec!["x64 stdout/line-2".to_string()],
    )];
    assert_eq!(
        stale_baseline_entries(&baseline, &run_sites, "x64"),
        ["engine_answer:x64 exit".to_string()],
    );
    // The other arch's entry: the retirement of a key that only the x64
    // run answers lands in no x86 group.
    assert!(stale_baseline_entries(&baseline, &run_sites, "x86").is_empty());
    assert!(stale_baseline_entries(&baseline, &[], "x64").is_empty());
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
fn the_report_file_lands_only_when_the_env_var_names_a_path() {
    // The report file is the report knob's own artifact (issue #84): an
    // unset or empty `RINE_CONFORMANCE_REPORT` names no destination and the
    // lane's human summary stands alone; a named path lands the JSON report
    // there, its parent dir keeping the raw captures beside it.
    assert_eq!(report_destination(None), None);
    assert_eq!(report_destination(Some(std::ffi::OsStr::new(""))), None);
    assert_eq!(
        report_destination(Some(std::ffi::OsStr::new("/tmp/lane/report.json"))),
        Some(PathBuf::from("/tmp/lane/report.json"))
    );
}

#[test]
fn the_case_trace_carries_every_maturity_lane_and_the_fallback_bindings() {
    // The per-case trace the divergence rides beside (issue #84): every
    // `ApiCall` row the run's recording wrappers streamed — the
    // implemented, partial and stubbed lanes alike — in run order, beside
    // the loader's import rows binding imports onto stub lanes, where the
    // registry counts a config-forced DLL's fallback stub as the `stubbed`
    // row and an `unimplemented` row marks an import nothing bound at all.
    // A fully-resolved import binding answers nothing the divergence
    // crossed and stays out.
    let events = vec![
        DevEvent::ApiCall {
            dll: "kernel32.dll".to_string(),
            name: "GetCurrentProcessId".to_string(),
            maturity: "implemented".to_string(),
            args: Vec::new(),
            retval: Some(1),
            thread_id: 7,
        },
        DevEvent::ApiCall {
            dll: "gdi32.dll".to_string(),
            name: "GetTextFaceAliasW".to_string(),
            maturity: "partial".to_string(),
            args: vec![1, 2],
            retval: Some(3),
            thread_id: 7,
        },
        DevEvent::ApiCall {
            dll: "kernel32.dll".to_string(),
            name: "ExitProcess".to_string(),
            maturity: "stubbed".to_string(),
            args: vec![],
            retval: None,
            thread_id: 9,
        },
        DevEvent::ImportsResolved {
            summaries: vec![DllSummary {
                dll_name: "gdi32.dll".to_string(),
                delay_load: false,
                resolved: 0,
                partial: 1,
                stubbed: 0,
                unimplemented: 1,
                imports: vec![
                    ImportResolution {
                        name: "GetTextFaceAliasW".to_string(),
                        kind: ImportResolutionKind::Partial,
                    },
                    ImportResolution {
                        name: "GetUserGeoID".to_string(),
                        kind: ImportResolutionKind::Unimplemented,
                    },
                    ImportResolution {
                        name: "GetCurrentProcessId".to_string(),
                        kind: ImportResolutionKind::Implemented,
                    },
                ],
            }],
            total_resolved: 0,
            total_partial: 1,
            total_stubbed: 0,
            total_unimplemented: 1,
        },
    ];
    let rows = trace_rows(&events);
    let named: Vec<(&str, String, String)> = rows
        .iter()
        .map(|row| {
            (
                row.kind,
                format!("{}!{}", row.dll, row.name),
                row.maturity.clone(),
            )
        })
        .collect();
    assert_eq!(
        named,
        [
            (
                "api-call",
                "kernel32.dll!GetCurrentProcessId".to_string(),
                "implemented".to_string()
            ),
            (
                "api-call",
                "gdi32.dll!GetTextFaceAliasW".to_string(),
                "partial".to_string()
            ),
            (
                "api-call",
                "kernel32.dll!ExitProcess".to_string(),
                "stubbed".to_string()
            ),
            (
                "import-binding",
                "gdi32.dll!GetTextFaceAliasW".to_string(),
                "partial".to_string()
            ),
            (
                "import-binding",
                "gdi32.dll!GetUserGeoID".to_string(),
                "unimplemented".to_string()
            ),
        ],
    );
    // A fallback-bound import was never a call the wrapper recorded: its
    // row answers no retval and no thread of its own.
    assert_eq!(rows[4].retval, None);
    assert_eq!(rows[4].thread_id, None);
    assert_eq!(rows[0].thread_id, Some(7));
}

#[test]
fn the_report_rows_carry_the_baselines_case_and_check_site_key() {
    // Report rows speak the baseline's language (issue #84): a filed
    // coverage bug and a baseline entry line up on the same
    // `<case>:<check site>` key, the exit-code row naming the exports the
    // run crossed and the stdout row crossing nothing of its own.
    let baseline = parse_baseline("engine_answer x86 stdout/line-2\n");
    let sites = divergence_sites(
        "x86",
        false,
        &[DiffRow {
            line: 2,
            kind: "stdout/line",
            wine: "answer: 1".into(),
            rine: "answer: 0".into(),
        }],
    );
    let crossed = vec!["gdi32.dll!GetUserGeoID (unimplemented import)".to_string()];
    let rows = divergence_rows(&baseline, "engine_answer", &sites, &crossed);
    let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(
        keys,
        ["engine_answer:x86 exit", "engine_answer:x86 stdout/line-2"]
    );
    assert_eq!(
        rows.iter().map(|row| row.baselined).collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(rows[0].crosses, crossed);
    assert!(rows[1].crosses.is_empty());
}

#[test]
fn the_report_names_the_raw_captures_kept_beside_it() {
    // The filing paths the report contract keeps: the lane writes each
    // case's raw captures to disk beside the report that quotes them, and
    // the fallback-stub case's run config — the knob its divergence turns
    // on — is kept and named too (issue #84).
    let files = capture_files(Path::new("target/conformance/probe"), None);
    assert_eq!(files.wine_stdout, "target/conformance/probe/wine.stdout");
    assert_eq!(files.wine_stderr, "target/conformance/probe/wine.stderr");
    assert_eq!(files.rine_stdout, "target/conformance/probe/rine.stdout");
    assert_eq!(files.rine_stderr, "target/conformance/probe/rine.stderr");
    assert_eq!(
        files.rine_events,
        "target/conformance/probe/rine.events.json"
    );
    assert_eq!(files.force_stub_config, None);
    let config = Path::new("target/conformance/fallback_stub/fallback_stub.config.toml");
    let files = capture_files(Path::new("target/conformance/fallback_stub"), Some(config));
    assert_eq!(
        files.force_stub_config.as_deref(),
        Some(config.display().to_string().as_str())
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

#[test]
fn ready_to_retire_rows_land_per_arch_never_hiding_a_retirement_behind_the_other_archs_divergence()
{
    // The summary reports the ready-to-retire rows per arch (issue #95):
    // a baseline key that stopped diverging on one arch retires there even
    // while the other arch still diverges at the same key — and the other
    // way around. One arch's divergence never hides the other's retirement.
    let baseline = parse_baseline("engine_answer exit\nwine_thread exit\n");
    let x64 = vec![
        ("engine_answer".to_string(), vec!["exit".to_string()]),
        ("wine_thread".to_string(), Vec::new()),
    ];
    let x86 = vec![
        ("engine_answer".to_string(), Vec::new()),
        ("wine_thread".to_string(), vec!["exit".to_string()]),
    ];
    let rows = ready_to_retire_rows(&baseline, &[("x64", &x64), ("x86", &x86)]);
    let grouped: Vec<(&str, &[String])> = rows
        .iter()
        .map(|group| (group.arch, group.entries.as_slice()))
        .collect();
    assert_eq!(
        grouped,
        [
            ("x64", ["wine_thread:exit".to_string()].as_slice()),
            ("x86", ["engine_answer:exit".to_string()].as_slice()),
        ]
    );
    // An arch that never ran its cases — no binaries, no helper — answers
    // no rows of its own.
    let x64_only = ready_to_retire_rows(&baseline, &[("x64", &x64)]);
    assert_eq!(x64_only.len(), 1);
    assert_eq!(x64_only[0].arch, "x64");
}

#[test]
fn an_x86_run_names_its_captures_dir_beside_the_x64_runs_under_the_same_case_name() {
    // Both arches build the same case sources, so the report names one
    // case's captures per arch (issue #95): the x86 dir carries the arch,
    // keeping the two runs' captures apart beside the report.
    assert_eq!(capture_dir_name("x64", "probe"), "probe");
    assert_eq!(capture_dir_name("x86", "probe"), "probe.x86");
}
