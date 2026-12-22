//! The run record a rine run writes, and the schema that owns it.
//!
//! `RINE_RUN_RECORD` routes a run's record to one of four destinations: the
//! value names a file, a directory (where the record keeps
//! [`RECORD_FILE_NAME`]), or `-` for standard output; an unset value keeps the
//! record in the run's app state directory. The record names the exact
//! rine build, the guest bytes that executed, where the loader mapped them,
//! and how the run ended.
//!
//! The schema is versioned by `schema`, so a consumer reads the tag before
//! trusting any other field. Keys are `snake_case`, and the schema reserves
//! `null` for a field the run cannot name rather than omitting it; a successful
//! run names every field, and null-valued fields arrive with the failed-run
//! record (issue #11). There are no timestamp fields: determinism knobs and a
//! virtual clock arrive with roadmap R5, which will add them.
//!
//! The launcher stages its record before the guest takes over, and every path
//! that ends the process calls [`write_run_record`] just before its process
//! exit call. A guest that returns from its entry point and one that calls
//! `exit` both end in that call; a run that import resolution sinks ends when
//! the launcher answers with its failure exit; and a guest that faults to a
//! fatal signal writes from the fault handler, before the `libc::_exit` that
//! skips every atexit handler.

use std::io::Write;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tracing::warn;

/// The schema tag a consumer reads before trusting any other field.
pub const SCHEMA_TAG: &str = "rine-run-record/v1";

/// The environment variable that routes the record's destination.
pub const DESTINATION_ENV: &str = "RINE_RUN_RECORD";

/// The file name the record keeps inside a directory destination. The schema
/// fixes the name so a consumer knows where to read it back without being
/// handed it.
pub const RECORD_FILE_NAME: &str = "run-record.json";

/// Where a run's record goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// A file the launcher writes, replacing whatever it held.
    File(PathBuf),
    /// Standard output, after the guest's own bytes reach the pipe.
    Stdout,
}

/// What this rine build stamped itself with.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct RineBuild {
    /// The semver the package metadata declares.
    pub version: String,
    /// The build revision compiled into the binary.
    pub build_hash: String,
    /// The target triple this binary was compiled for.
    pub host_triple: String,
}

/// The guest image the run executed.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct GuestRun {
    /// The path the launcher was asked to run.
    pub path: String,
    /// The sha256 of the guest bytes, lowercase hex.
    pub sha256: String,
    /// The PE machine this run executed, named the way COFF names it.
    pub machine: String,
}

/// Where the loader mapped the guest image.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct LoadedRun {
    /// The address the image landed at, in hex.
    pub actual_base: String,
    /// The size of the mapped image.
    pub size: u64,
    /// The delta between the actual base and the preferred base.
    pub relocation_delta: i64,
}

/// The config identity a run consumed. Two runs share a config identity when
/// their digests match; an engineer comparing two captures reads `config` to
/// tell whether the runs saw the same configuration.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ConfigRun {
    /// The path of the config file on disk. A run against the default config
    /// names no file, so this is `null` while the digest still names one.
    pub path: Option<String>,
    /// The sha256 of the config file's bytes — or, with no file on disk, of
    /// the default config's canonical serialization. Lowercase hex.
    pub sha256: String,
}

/// The record a launcher stages before the guest takes over. The launcher
/// stages it with the loader not yet reached, and fills `loaded` in when the
/// image maps; a resolution failure keeps `loaded` null, and the record still
/// names the run.
#[derive(Clone, Debug)]
pub struct RunRecord {
    pub rine: RineBuild,
    pub guest: GuestRun,
    pub config: ConfigRun,
    pub loaded: Option<LoadedRun>,
}

/// How the run ended.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
struct RunOutcome {
    exit_code: i32,
}

/// The record as written, with the schema tag leading and the outcome the run
/// ended with. Field order is the key order of the JSON document.
#[derive(Serialize)]
struct Stamped<'a> {
    schema: &'static str,
    rine: &'a RineBuild,
    guest: &'a GuestRun,
    config: &'a ConfigRun,
    loaded: &'a Option<LoadedRun>,
    outcome: RunOutcome,
}

// Owner: the launcher process that loaded the guest image. Staged once, before
// PE entry, and read by whichever exit call ends the run. The lock pairs with
// the loaded fill, which lands later in the same run. The destination travels
// with the record: the launcher routes it once, at the stage.
static STAGED_RECORD: std::sync::Mutex<Option<(RunRecord, Destination)>> =
    std::sync::Mutex::new(None);

// Owner: `write_run_record`. The guard keeps the write idempotent across the
// several exit calls one run can make, so only the first names the exit code.
static RECORD_WRITTEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stage the run's record for the process that stamps it, and route where it
/// goes. Owner: the runtime that loaded the guest image — the launcher for a
/// native guest, the x86 helper runtime for a 32-bit one — before it transfers
/// control to the guest entry point. Staging twice keeps the first record and
/// its destination, the ones the guest's own exit call stamps.
///
/// Staging also arms the exit seam that writes the record: glibc's
/// `on_exit` hands a callback the status `exit` was called with, which
/// `atexit` cannot see. Every path that ends a run ends in libc `exit`, so
/// registering at the stage, before PE entry, covers them all: the guest's
/// own `exit` and `ExitProcess` reach it through rine's reimplementations, a
/// failed launcher run reaches it through `std::process::exit`, and a helper
/// `main` that returns hands its status to the C runtime.
pub fn stage_run_record(record: RunRecord, destination: Destination) {
    let mut staged = STAGED_RECORD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    staged.get_or_insert((record, destination));
    EXIT_SEAM.call_once(|| {
        // SAFETY: a run stages once, before PE entry, on the single thread
        // that owns the process; registering twice would queue the callback
        // twice and the guard in `write_run_record` makes the second one
        // cheap.
        unsafe { on_exit(write_record_on_exit, std::ptr::null_mut()) };
    });
}

// Registers once per process: the staging that owns a record also arms the
// exit seam that writes it.
static EXIT_SEAM: std::sync::Once = std::sync::Once::new();

// The libc crate does not expose glibc's `on_exit` on Linux, which leaves the
// declaration to this module.
unsafe extern "C" {
    fn on_exit(
        func: extern "C" fn(i32, *mut std::ffi::c_void),
        arg: *mut std::ffi::c_void,
    ) -> std::ffi::c_int;
}

extern "C" fn write_record_on_exit(exit_code: i32, _arg: *mut std::ffi::c_void) {
    write_run_record(exit_code);
}

/// Fill the staged record once the loader has mapped the guest image. A
/// resolution failure leaves `loaded` null, and the record still names the
/// run. Stages a record only when the run already staged one.
pub fn stage_mapped_image(loaded: LoadedRun) {
    let mut staged = STAGED_RECORD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((record, _)) = staged.as_mut() {
        record.loaded.get_or_insert(loaded);
    }
}

/// Routes where a run's record goes, and takes `app_state_dir` as the app's
/// own state directory: the place the record lands when `RINE_RUN_RECORD`
/// names nothing. A value naming an existing directory, or naming a path with
/// a trailing separator, gets [`RECORD_FILE_NAME`] inside it; a bare `-` names
/// standard output; any other value names the file it paths to; and no value
/// at all — or an empty one — keeps the record in `app_state_dir`. The
/// launcher routes once, at the stage: a guest that rewrites the variable
/// afterwards cannot move a record already staged.
pub fn route_destination(app_state_dir: &Path) -> Destination {
    destination_from_value(&std::env::var_os(DESTINATION_ENV).unwrap_or_default())
        .unwrap_or_else(|| Destination::File(app_state_dir.join(RECORD_FILE_NAME)))
}

/// Routes the record of a run whose config arrived by flag (issue #50).
/// Such a run persists no per-app state, so it has no app state directory
/// to fall back on: its destination variable must name a place outright —
/// a file, a directory, or `-` for standard output. `None` is the refusal
/// the run fails on, with the text from [`no_destination_diagnostic`].
pub fn require_explicit_destination() -> Option<Destination> {
    destination_from_value(&std::env::var_os(DESTINATION_ENV).unwrap_or_default())
}

/// The one refusal text both launchers print when a run whose config
/// arrived by flag names no record destination, so the diagnostic reads
/// the same however the run reached the launcher.
pub fn no_destination_diagnostic() -> String {
    format!(
        "a run whose config arrives by flag persists no per-app state, so its run record has no \
         fallback: set {DESTINATION_ENV} to a file path, a directory, or `-` for standard output"
    )
}

/// Routes one value of the destination spelling — a value of
/// [`DESTINATION_ENV`], or the run input the CLI folds into one — to a
/// destination, applying the schema's rules: `-` names standard output, an
/// existing directory or a value with a trailing separator names a directory
/// that takes [`RECORD_FILE_NAME`], and any other value names the file it
/// paths to. An empty value, or no value at all, names nothing: `None` says
/// the caller routes by its own fallback.
pub fn destination_from_value(value: &std::ffi::OsStr) -> Option<Destination> {
    if value.is_empty() {
        return None;
    }
    if value == "-" {
        return Some(Destination::Stdout);
    }
    // A trailing separator is how a run names a directory it has not made
    // yet; without the marker the same value would name a plain file.
    if value.as_bytes().ends_with(b"/") {
        return Some(Destination::File(
            without_trailing_separator(value).join(RECORD_FILE_NAME),
        ));
    }
    let path = PathBuf::from(value);
    if path.is_dir() {
        return Some(Destination::File(path.join(RECORD_FILE_NAME)));
    }
    Some(Destination::File(path))
}

fn without_trailing_separator(value: &std::ffi::OsStr) -> PathBuf {
    let bytes = &value.as_bytes()[..value.as_bytes().len() - 1];
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// Writes the staged record at the exit seam, stamped with `exit_code`, to
/// the destination the run staged with it. A run that staged nothing writes
/// nothing. Only the first call writes; the exit calls that end a process run
/// once each, and a crash path may follow one.
pub fn write_run_record(exit_code: i32) {
    write_staged_record(exit_code, FlushBeforeStdout::Yes);
}

/// The crash path's write, from a fatal-signal handler that may sit inside a
/// `printf` holding the C library's stdio lock. The flush a clean exit seam
/// would run deadlocks there, and `libc::_exit` drops the guest's buffered
/// output either way, so the handler skips it.
pub fn write_run_record_from_fault_handler(exit_code: i32) {
    write_staged_record(exit_code, FlushBeforeStdout::No);
}

// Whether a standard-output write flushes the guest's C streams first.
enum FlushBeforeStdout {
    Yes,
    No,
}

fn write_staged_record(exit_code: i32, flush: FlushBeforeStdout) {
    // A guest that faults calls here from a signal handler, where blocking
    // for the staging lock would deadlock the fault's own thread. A handler
    // that cannot take the lock skips the write: a run caught mid-staging
    // carries a record not yet worth stamping anyway.
    let staged = match STAGED_RECORD.try_lock() {
        Ok(guard) => guard.clone(),
        Err(std::sync::TryLockError::WouldBlock) => return,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().clone(),
    };
    let Some((record, destination)) = staged else {
        return;
    };
    if RECORD_WRITTEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }

    // Standard output carries no framing a multi-line record could hide in,
    // so that destination takes one JSON line; a file takes the readable one.
    let rendered = match destination {
        Destination::Stdout => to_json_line(&record, exit_code),
        Destination::File(_) => to_json_string(&record, exit_code),
    };
    let json = match rendered {
        Ok(json) => json,
        Err(error) => {
            warn!(%error, "failed to render the run record");
            return;
        }
    };

    if let Err(error) = write_to_destination(&json, &destination, flush) {
        // The destination is a run's own choice, so a failed write is worth
        // naming in full rather than as a path that might not be one.
        warn!(%error, ?destination, "failed to write the run record");
    }
}

/// Puts the rendered record where the run routed it. A file destination may
/// name directories the run has not made yet, so the parent lands first; the
/// app state directory is the launcher's to make, and a named directory
/// destination exists by the time the run routes to it.
fn write_to_destination(
    json: &str,
    destination: &Destination,
    flush: FlushBeforeStdout,
) -> std::io::Result<()> {
    match destination {
        Destination::File(path) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut file = std::fs::File::create(path)?;
            file.write_all(json.as_bytes())
        }
        Destination::Stdout => {
            let stdout = std::io::stdout();
            if matches!(flush, FlushBeforeStdout::Yes) {
                // The exit seam runs before the C library flushes the streams
                // a guest wrote through, so without the flush the record would
                // land ahead of output the guest never flushed itself.
                flush_host_c_stdio();
            }
            let mut stdout = stdout.lock();
            stdout.write_all(json.as_bytes())?;
            stdout.flush()
        }
    }
}

/// Flushes the streams the host's C library owns, so the guest's own bytes
/// reach standard output before the record does.
///
/// # Safety
///
/// `fflush` with a null pointer touches only the host's own stream handles:
/// no guest pointer is read, and the exit seam that calls this runs on the
/// thread ending the run, where no other frame holds the C library's stdio
/// lock. The fatal-signal handler that may hold that lock writes through
/// [`write_run_record_from_fault_handler`], which skips this flush.
fn flush_host_c_stdio() {
    unsafe { libc::fflush(std::ptr::null_mut()) };
}

/// The record's JSON, with the schema tag and the outcome the run ended with.
pub fn to_json_string(record: &RunRecord, exit_code: i32) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&stamped(record, exit_code)).map(|json| format!("{json}\n"))
}

/// The record as one JSON line, for the destination that shares standard
/// output with the guest and has no framing to lean on.
fn to_json_line(record: &RunRecord, exit_code: i32) -> Result<String, serde_json::Error> {
    serde_json::to_string(&stamped(record, exit_code)).map(|json| format!("{json}\n"))
}

fn stamped(record: &RunRecord, exit_code: i32) -> Stamped<'_> {
    Stamped {
        schema: SCHEMA_TAG,
        rine: &record.rine,
        guest: &record.guest,
        config: &record.config,
        loaded: &record.loaded,
        outcome: RunOutcome { exit_code },
    }
}

/// The config identity a run stamps: what config file it read and what the
/// effective config hashed to. A file on disk hashes over its own bytes and
/// names its path; with none, the digest covers the canonical serialization of
/// the config the run executed, stable across runs of the same fixture and
/// state.
///
/// Only the runtime that read the config knows where it looked, so the caller
/// hands in the path its own lookup resolved. The launcher's `ConfigManager`
/// and the x86 helper runtime's [`config::config_path`] agree on that layout.
pub fn config_identity(config_path: &Path, config: &impl Serialize) -> ConfigRun {
    if !config_path.exists() {
        return ConfigRun {
            path: None,
            sha256: sha256_hex(&canonical_config_bytes(config)),
        };
    }
    // The run loaded this file already, so this read fails only across a
    // deletion race, and the canonical bytes then hash the config this run did
    // consume. A config this crate defines cannot fail to serialize, so a panic
    // inside `canonical_config_bytes` names a bug, not domain data.
    let bytes = std::fs::read(config_path).unwrap_or_else(|_| canonical_config_bytes(config));
    ConfigRun {
        path: Some(config_path.display().to_string()),
        sha256: sha256_hex(&bytes),
    }
}

/// The canonical form of a config: `serde_json`'s `Value` tree is key-ordered
/// internally, so going through it sorts every map in the config — equal
/// configs serialize to equal bytes whatever order their HashMaps hold their
/// entries in, across processes as well as within one. A run with no config
/// file on disk hashes these bytes, so two runtimes that agree on a config
/// agree on its digest.
///
/// Serializing a config this crate defines cannot fail, so the expects name a
/// bug: a config type that grew a hand-written `Serialize` that errors.
pub fn canonical_config_bytes(config: &impl Serialize) -> Vec<u8> {
    let document = serde_json::to_value(config).expect("the config must serialize");
    serde_json::to_vec(&document).expect("the config document must serialize")
}

/// The sha256 of the bytes a run executed, lowercase hex. The launcher hands
/// the guest bytes it read, so the digest names what executed, not a path.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_destination_routes_where_the_schema_names() {
        // No variable (or an empty one): the value names no destination, so
        // a plain run keeps the record beside its app state, and a hermetic
        // run refuses it (issue #50).
        assert_eq!(destination_from_value(std::ffi::OsStr::new("")), None);
        // `-` names standard output.
        assert_eq!(
            destination_from_value(std::ffi::OsStr::new("-")),
            Some(Destination::Stdout)
        );
        // A directory takes the record inside it, under the fixed name: an
        // existing one by what it is …
        assert_eq!(
            destination_from_value(std::ffi::OsStr::new("/tmp")),
            Some(Destination::File(
                PathBuf::from("/tmp").join(RECORD_FILE_NAME)
            ))
        );
        // … and a trailing separator names one before it exists on disk.
        assert_eq!(
            destination_from_value(std::ffi::OsStr::new("/tmp/lane/")),
            Some(Destination::File(
                PathBuf::from("/tmp/lane").join(RECORD_FILE_NAME)
            ))
        );
        // Any other value is a file path of its own.
        assert_eq!(
            destination_from_value(std::ffi::OsStr::new("/tmp/capture.json")),
            Some(Destination::File(PathBuf::from("/tmp/capture.json")))
        );
    }

    #[test]
    fn standard_output_gets_one_json_line_and_a_file_the_readable_one() {
        let record = staged_record();
        let line = to_json_line(&record, 7).expect("the line must render");
        assert_eq!(
            line.lines().count(),
            1,
            "standard output shares the stream with the guest, so the record \
             owns one line a consumer can find whole"
        );
        assert!(line.ends_with("}\n"));

        let document =
            serde_json::from_str::<serde_json::Value>(&line).expect("the line parses on its own");
        assert_eq!(document["schema"], serde_json::Value::from(SCHEMA_TAG));

        // The file destination keeps the readable layout a consumer parses
        // once the schema tag has been read.
        assert!(
            to_json_string(&record, 7)
                .expect("the file record must render")
                .lines()
                .count()
                > 1
        );
    }

    fn staged_record() -> RunRecord {
        RunRecord {
            rine: RineBuild {
                version: "0.1.4".to_owned(),
                build_hash: "9d5f462".to_owned(),
                host_triple: "x86_64-unknown-linux-gnu".to_owned(),
            },
            guest: GuestRun {
                path: "guest.exe".to_owned(),
                sha256: "ba52c9".to_owned(),
                machine: "amd64".to_owned(),
            },
            config: ConfigRun {
                path: Some("/home/rine/.rine/apps/guest/config.toml".to_owned()),
                sha256: "c0ffee".to_owned(),
            },
            loaded: Some(LoadedRun {
                actual_base: "0x140000000".to_owned(),
                size: 4096,
                relocation_delta: 0,
            }),
        }
    }

    #[test]
    fn a_record_leads_with_the_schema_tag_and_its_sections() {
        let json = to_json_string(&staged_record(), 7).expect("the record must render");
        let document: serde_json::Value =
            serde_json::from_str(&json).expect("the record must parse");

        assert_eq!(
            document,
            serde_json::json!({
                "schema": "rine-run-record/v1",
                "rine": {
                    "version": "0.1.4",
                    "build_hash": "9d5f462",
                    "host_triple": "x86_64-unknown-linux-gnu",
                },
                "guest": {
                    "path": "guest.exe",
                    "sha256": "ba52c9",
                    "machine": "amd64",
                },
                "config": {
                    "path": "/home/rine/.rine/apps/guest/config.toml",
                    "sha256": "c0ffee",
                },
                "loaded": {
                    "actual_base": "0x140000000",
                    "size": 4096,
                    "relocation_delta": 0,
                },
                "outcome": { "exit_code": 7 },
            })
        );
    }

    #[test]
    fn a_run_that_never_mapped_names_its_sections_null() {
        let mut record = staged_record();
        record.loaded = None;
        record.config.path = None;
        let document: serde_json::Value =
            serde_json::from_str(&to_json_string(&record, 1).expect("the record must render"))
                .expect("the record must parse");

        // The schema reserves null: a failed run names the sections it can,
        // and the sections it cannot name stay present.
        assert_eq!(document["config"]["path"], serde_json::Value::Null);
        assert_eq!(document["loaded"], serde_json::Value::Null);
    }

    #[test]
    fn the_digest_names_the_guest_bytes_it_hashed() {
        // The FIPS 180-3 example for "abc", and the empty string's digest.
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
