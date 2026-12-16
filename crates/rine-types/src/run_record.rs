//! The run record a rine run writes, and the schema that owns it.
//!
//! `RINE_RUN_RECORD` names where a run's record goes. The record names the
//! exact rine build, the guest bytes that executed, where the loader mapped
//! them, and how the run ended.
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
use std::path::PathBuf;

use serde::Serialize;
use tracing::warn;

/// The schema tag a consumer reads before trusting any other field.
pub const SCHEMA_TAG: &str = "rine-run-record/v1";

/// The environment variable that routes the record's destination.
pub const DESTINATION_ENV: &str = "RINE_RUN_RECORD";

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
// the loaded fill, which lands later in the same run.
static STAGED_RECORD: std::sync::Mutex<Option<RunRecord>> = std::sync::Mutex::new(None);

// Owner: `write_run_record`. The guard keeps the write idempotent across the
// several exit calls one run can make, so only the first names the exit code.
static RECORD_WRITTEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stage the run's record for the process that stamps it. Owner: the launcher,
/// before it transfers control to the guest entry point. Staging twice keeps
/// the first record, which is the one the guest's own exit call stamps.
pub fn stage_run_record(record: RunRecord) {
    let mut staged = STAGED_RECORD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    staged.get_or_insert(record);
}

/// Fill the staged record once the loader has mapped the guest image. A
/// resolution failure leaves `loaded` null, and the record still names the
/// run. Stages a record only when the run already staged one.
pub fn stage_mapped_image(loaded: LoadedRun) {
    let mut staged = STAGED_RECORD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(record) = staged.as_mut() {
        record.loaded.get_or_insert(loaded);
    }
}

/// Writes the staged record, stamped with `exit_code`, to the destination
/// `RINE_RUN_RECORD` names. A run that staged nothing, or named no
/// destination, writes nothing. Only the first call writes; the exit calls
/// that end a process run once each, and a crash path may follow one.
pub fn write_run_record(exit_code: i32) {
    // A guest that faults calls here from a signal handler, where blocking
    // for the staging lock would deadlock the fault's own thread. A handler
    // that cannot take the lock skips the write: a run caught mid-staging
    // carries a record not yet worth stamping anyway.
    let record = match STAGED_RECORD.try_lock() {
        Ok(guard) => guard.clone(),
        Err(std::sync::TryLockError::WouldBlock) => return,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().clone(),
    };
    let Some(record) = record else {
        return;
    };
    let Some(destination) = destination() else {
        return;
    };
    if RECORD_WRITTEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }

    let json = match to_json_string(&record, exit_code) {
        Ok(json) => json,
        Err(error) => {
            warn!(%error, "failed to render the run record");
            return;
        }
    };

    if let Err(error) =
        std::fs::File::create(&destination).and_then(|mut file| file.write_all(json.as_bytes()))
    {
        warn!(%error, path = %destination.display(), "failed to write the run record");
    }
}

/// The record's JSON, with the schema tag and the outcome the run ended with.
pub fn to_json_string(record: &RunRecord, exit_code: i32) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&Stamped {
        schema: SCHEMA_TAG,
        rine: &record.rine,
        guest: &record.guest,
        config: &record.config,
        loaded: &record.loaded,
        outcome: RunOutcome { exit_code },
    })
    .map(|json| format!("{json}\n"))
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

/// Where the record goes. Issue #10 routes a file path; issue #12 adds the
/// directory, stdout, and per-app default destinations.
fn destination() -> Option<PathBuf> {
    std::env::var_os(DESTINATION_ENV).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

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
