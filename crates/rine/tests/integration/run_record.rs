//! Issue #10: a native x64 run writes its run record where
//! `RINE_RUN_RECORD` says. The process seam spawns the built launcher against a
//! fixture, so the assertions read the record the way the environment
//! variable's reader does.

use serde_json::Value;
use std::path::Path;

use crate::common::{fixture, fixture_arch, run_rine_with_env, unique_temp_dir, x86_helper};

/// Reads a record field the way any consumer reads one: a missing or wrongly-typed
/// field becomes `None`, so the assertion names the field it checks.
fn field<'a>(record: &'a Value, section: &str, key: &str) -> Option<&'a Value> {
    record.get(section)?.get(key)
}

/// Reads `SizeOfImage` and `ImageBase` from the fixture's own optional header.
/// The test compares the record against the file, not against the loader, so a
/// loader bug in either value fails the assertion.
fn mapped_size_and_preferred_base(guest: &Path) -> (u64, u64) {
    let bytes = std::fs::read(guest).expect("the fixture must be readable");
    let pe_header = u32::from_le_bytes(
        bytes[0x3c..0x40]
            .try_into()
            .expect("the e_lfanew pointer must be readable"),
    ) as usize;
    let optional = pe_header + 24;
    assert_eq!(
        u16::from_le_bytes(bytes[optional..optional + 2].try_into().unwrap()),
        0x20b,
        "a native x64 fixture must be PE32+"
    );
    // PE32+ optional header offsets: ImageBase at 0x18, SizeOfImage at 0x38.
    let image_base =
        u64::from_le_bytes(bytes[optional + 0x18..optional + 0x20].try_into().unwrap());
    let size_of_image =
        u32::from_le_bytes(bytes[optional + 0x38..optional + 0x3c].try_into().unwrap()) as u64;
    (size_of_image, image_base)
}

fn hex_address(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

#[test]
fn a_native_x64_run_stamps_its_record_where_the_lane_asks() {
    // The x86 helper runtime writes its own record under the same schema;
    // that is issue #13, and the launcher dispatches instead of loading.
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("exit_code");
    let record_path = unique_temp_dir("run-record").join("run.json");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[("RINE_RUN_RECORD", record_path.to_str().unwrap())],
    );

    // The guest keeps its own stdio; the record goes to the named file.
    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "a run record must not write to the guest's stderr"
    );

    let written = std::fs::read_to_string(&record_path)
        .unwrap_or_else(|error| panic!("{} must hold the record: {error}", record_path.display()));
    let record: Value = written.parse().expect("the record must be JSON");

    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );

    let guest_path = field(&record, "guest", "path").and_then(Value::as_str);
    assert_eq!(guest_path, Some(guest.display().to_string().as_str()));
    assert_eq!(
        field(&record, "guest", "machine").and_then(Value::as_str),
        Some("amd64")
    );

    // The digest names the bytes that executed; the test hashes the fixture
    // bytes themselves, so a stale guest is caught.
    let guest_bytes = std::fs::read(&guest).expect("the fixture must be readable");
    let digest = {
        use sha2::Digest as _;
        let mut hasher = sha2::Sha256::new();
        hasher.update(&guest_bytes);
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    assert_eq!(
        field(&record, "guest", "sha256").and_then(Value::as_str),
        Some(digest.as_str())
    );

    let (expected_size, preferred_base) = mapped_size_and_preferred_base(&guest);
    let actual_base = field(&record, "loaded", "actual_base")
        .and_then(Value::as_str)
        .and_then(hex_address)
        .expect("actual_base must be a hex number");
    let relocation_delta = field(&record, "loaded", "relocation_delta")
        .and_then(Value::as_i64)
        .expect("relocation_delta must be a number");
    assert_eq!(
        actual_base as i128,
        preferred_base as i128 + relocation_delta as i128,
        "the record's actual base is the preferred base plus the delta"
    );
    assert_eq!(
        field(&record, "loaded", "size").and_then(Value::as_u64),
        Some(expected_size)
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42)
    );
}

// ── Issue #12: where the record goes: a directory, standard output, or the ──
// ── run's app state directory                                                     ──

use rine_types::run_record::RECORD_FILE_NAME;

/// Reads the record a run wrote to a file, so a destination test can name
/// what it wrote instead of how it reads.
fn record_in_file(path: &Path) -> Value {
    let written = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{} must hold the record: {error}", path.display()));
    written.parse().expect("the record must be JSON")
}

#[test]
fn a_directory_destination_stamps_the_record_inside_it() {
    // The variable names a directory and needs no file name of its own: the
    // record lands inside the directory, under the name the schema fixes.
    if fixture_arch() != "x64" {
        return;
    }

    let directory = unique_temp_dir("record-directory");
    let home = unique_temp_dir("record-directory-home");
    let guest = fixture("exit_code");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            (
                "RINE_RUN_RECORD",
                directory
                    .to_str()
                    .expect("a temp directory path that is plain UTF-8"),
            ),
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let record = record_in_file(&directory.join(RECORD_FILE_NAME));
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42)
    );
}

#[test]
fn a_directory_destination_the_run_has_not_made_yet_still_takes_the_record() {
    // A run may route to a directory it creates as it goes: the trailing
    // separator says "directory" before the path exists on disk.
    if fixture_arch() != "x64" {
        return;
    }

    let lane = unique_temp_dir("record-lane");
    let home = unique_temp_dir("record-lane-home");
    let directory = format!("{}/records/", lane.display());
    let guest = fixture("exit_code");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            ("RINE_RUN_RECORD", directory.as_str()),
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let record = record_in_file(&lane.join("records").join(RECORD_FILE_NAME));
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42)
    );
}

#[test]
fn stdout_destination_keeps_the_record_parseable_after_the_guests_own_lines() {
    // `-` names standard output: a scripted consumer reads the record off
    // the same pipe the guest writes to, and stderr stays the guest's.
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("hello_puts");
    let home = unique_temp_dir("stdout-home");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            ("RINE_RUN_RECORD", "-"),
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(0),
        "the guest must run, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "the record must not touch the guest's stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    // The record owns one line: a consumer that never knew what the guest
    // would print takes the last line of the stream and parses all of it.
    let mut lines = stdout.lines();
    let last_line = lines
        .next_back()
        .expect("standard output ends with the record");
    let record: Value = last_line
        .parse()
        .expect("the record is one JSON line a consumer parses whole");
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "guest", "path").and_then(Value::as_str),
        Some(guest.display().to_string().as_str())
    );
    // And the guest keeps its own bytes, which reach the pipe first.
    const GUEST_LINE: &str = "Hello from rine!";
    assert_eq!(
        stdout.lines().next(),
        Some(GUEST_LINE),
        "the guest's output leads: {stdout:?}"
    );
    assert_eq!(
        stdout.lines().count(),
        2,
        "the record lands on no line but its own"
    );
}

#[test]
fn an_unset_destination_keeps_the_record_in_the_app_state_directory() {
    // A plain human run needs no plumbing at all: the record lands in the
    // app state directory, under the name the schema fixes.
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("exit_code");
    let home = unique_temp_dir("default-home");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[(
            "HOME",
            home.to_str().expect("a temp path that is plain UTF-8"),
        )],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The harness knows the layout the launcher owns: `~/.rine/apps/<hash>`.
    let app_state_dir = home.join(".rine").join("apps");
    let record = record_in_file(
        &app_state_dir
            .join(rine_types::config::app_hash(&guest))
            .join(RECORD_FILE_NAME),
    );
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42)
    );
}

// ── Issue #11: the config hash lands; failed and crashed runs write their record ──

/// Reads a digest the way a consumer reads one: sixty-four lowercase hex digits.
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

fn digest_of(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn config_identity_lands_in_the_record() {
    // Two captures compare config identity through the record: the same
    // fixture and state hash the same across runs, and a file's bytes hash
    // directly rather than through a default.
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("exit_code");

    // No config file on disk: the hash covers the default config's canonical
    // serialization, and `config.path` stays null.
    let home = unique_temp_dir("config-home");
    let first = unique_temp_dir("config-first").join("run.json");
    let second = unique_temp_dir("config-second").join("run.json");
    for record_path in [&first, &second] {
        let output = run_rine_with_env(
            &guest,
            &[],
            &[
                ("RINE_RUN_RECORD", record_path.to_str().unwrap()),
                ("HOME", home.to_str().unwrap()),
            ],
        );
        assert_eq!(output.status.code(), Some(42), "the guest must run");
    }
    let first: Value = std::fs::read_to_string(&first)
        .expect("the first run wrote its record")
        .parse()
        .unwrap();
    let second: Value = std::fs::read_to_string(&second)
        .expect("the second run wrote its record")
        .parse()
        .unwrap();

    assert_eq!(field(&first, "config", "path"), Some(&Value::Null));
    let default_digest = field(&first, "config", "sha256")
        .and_then(Value::as_str)
        .expect("the record must carry a config digest");
    assert!(
        is_sha256_hex(default_digest),
        "the config digest must be hex"
    );
    // Stable across runs of the same fixture and state.
    assert_eq!(
        field(&second, "config", "sha256").and_then(Value::as_str),
        Some(default_digest),
        "the config digest must be stable across runs"
    );

    // A config file on disk: the record names it and hashes the file's
    // bytes. The app dir is named by the same key the launcher resolves.
    let home_with_file = unique_temp_dir("config-home-with-file");
    let app_dir = home_with_file
        .join(".rine")
        .join("apps")
        .join(rine_types::config::app_hash(&guest));
    std::fs::create_dir_all(&app_dir).expect("the app config dir must be creatable");
    let config_file = app_dir.join("config.toml");
    let config_bytes = "windows_version = \"win10\"\n".to_owned();
    std::fs::write(&config_file, &config_bytes).expect("the config file must be writable");

    let record_path = unique_temp_dir("config-third").join("run.json");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            ("RINE_RUN_RECORD", record_path.to_str().unwrap()),
            ("HOME", home_with_file.to_str().unwrap()),
        ],
    );
    assert_eq!(output.status.code(), Some(42), "the guest must run");
    let third: Value = std::fs::read_to_string(&record_path)
        .expect("the third run wrote its record")
        .parse()
        .unwrap();
    assert_eq!(
        field(&third, "config", "path").and_then(Value::as_str),
        Some(
            config_file
                .to_str()
                .expect("the config path is plain ASCII")
        ),
    );
    let file_digest = field(&third, "config", "sha256")
        .and_then(Value::as_str)
        .expect("a config digest");
    assert_eq!(
        file_digest,
        digest_of(config_bytes.as_bytes()),
        "the hash covers the config file's bytes"
    );
    assert_ne!(
        file_digest, default_digest,
        "the file hash and the default hash differ"
    );
}

#[test]
fn a_guest_that_fails_import_resolution_still_writes_its_record() {
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("unimplemented_import");
    let home = unique_temp_dir("failed-home");
    let record_path = unique_temp_dir("failed-record").join("run.json");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            ("RINE_RUN_RECORD", record_path.to_str().unwrap()),
            ("HOME", home.to_str().unwrap()),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(1),
        "the failed run answers with the launcher's failure code"
    );
    assert!(
        output.stdout.is_empty(),
        "the guest never reached its entry point"
    );

    let written = std::fs::read_to_string(&record_path)
        .unwrap_or_else(|error| panic!("{} must hold the record: {error}", record_path.display()));
    let record: Value = written.parse().expect("the record must be JSON");
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    let guest_path = field(&record, "guest", "path").and_then(Value::as_str);
    assert_eq!(guest_path, Some(guest.display().to_string().as_str()));
    // The loader reached a mapped image, so `loaded` names it.
    assert!(
        field(&record, "loaded", "actual_base")
            .and_then(Value::as_str)
            .is_some(),
        "the record names the image the loader mapped"
    );
    assert!(
        field(&record, "config", "sha256")
            .and_then(Value::as_str)
            .is_some_and(is_sha256_hex),
        "the failed record carries the config identity"
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(1)
    );
}

#[test]
fn the_terminate_crash_route_writes_the_record_before_terminating() {
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("set_unhandled_exception_filter");
    let home = unique_temp_dir("crash-home");
    let record_path = unique_temp_dir("crash-record").join("run.json");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            ("RINE_RUN_RECORD", record_path.to_str().unwrap()),
            ("HOME", home.to_str().unwrap()),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(139),
        "the crash exits 128+SIGSEGV"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("seh_filter_called: ok"),
        "the guest's own filter ran: {stdout}"
    );

    let written = std::fs::read_to_string(&record_path)
        .unwrap_or_else(|error| panic!("{} must hold the record: {error}", record_path.display()));
    let record: Value = written.parse().expect("the record must be JSON");
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    // The crash ran after the loader mapped the image and before entry returned.
    assert!(
        field(&record, "loaded", "actual_base")
            .and_then(Value::as_str)
            .is_some(),
        "the record names the mapped image"
    );
    assert!(
        field(&record, "guest", "sha256")
            .and_then(Value::as_str)
            .is_some_and(is_sha256_hex),
        "the crashed record hashes the guest bytes"
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(139),
        "the record's outcome names the terminating exit"
    );
}

// ── Issue #13: the x86 helper runtime stamps its own run, under the same ──
// ── schema and with the helper's build identity                           ──

/// The revision stamp is git's short form, or `unknown` for a build with no
/// git tree behind it.
fn is_revision_stamp(value: &str) -> bool {
    value == "unknown" || (value.len() >= 4 && value.chars().all(|c| c.is_ascii_hexdigit()))
}

#[test]
fn an_x86_run_stamps_the_helpers_record_where_the_lane_asks() {
    // The helper runtime is the binary that ran the guest, so the record it
    // writes names the helper's build, not the launcher's.
    if fixture_arch() != "x86" {
        return;
    }
    let Some(_helper) = x86_helper() else {
        panic!(
            "the x86 record lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    };

    let guest = fixture("exit_code");
    let home = unique_temp_dir("x86-record-home");
    let record_path = unique_temp_dir("x86-record").join("run.json");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[
            (
                "RINE_RUN_RECORD",
                record_path
                    .to_str()
                    .expect("a temp path that is plain UTF-8"),
            ),
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "a record must not write to the guest's stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let record = record_in_file(&record_path);
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1"),
        "both arches hand the consumer one schema"
    );

    // The host triple says which runtime served the run: the x86 helper is
    // built for the i686 triple, and its stamp comes from its own build.
    assert_eq!(
        field(&record, "rine", "host_triple").and_then(Value::as_str),
        Some("i686-unknown-linux-gnu"),
        "the record names the runtime that ran the guest"
    );
    let build_hash = field(&record, "rine", "build_hash")
        .and_then(Value::as_str)
        .expect("the helper stamps its own revision");
    assert!(
        is_revision_stamp(build_hash),
        "the helper carries a revision, not the launcher's: {build_hash}"
    );
    // The lane checks a git tree out, so a helper stamped `unknown` never read
    // its own tree and never named the build that ran the guest.
    assert_ne!(
        build_hash, "unknown",
        "the checkout backs the helper's revision stamp"
    );

    assert_eq!(
        field(&record, "guest", "machine").and_then(Value::as_str),
        Some("i386"),
        "the record names the machine the helper ran"
    );
    let guest_bytes = std::fs::read(&guest).expect("the fixture must be readable");
    assert_eq!(
        field(&record, "guest", "sha256").and_then(Value::as_str),
        Some(digest_of(&guest_bytes).as_str()),
        "the digest names the bytes the helper executed"
    );
    assert!(
        field(&record, "config", "sha256")
            .and_then(Value::as_str)
            .is_some_and(is_sha256_hex),
        "the helper hashes the config identity the run consumed"
    );
    assert!(
        field(&record, "loaded", "actual_base")
            .and_then(Value::as_str)
            .is_some(),
        "the helper names the image its loader mapped"
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42),
        "the helper's record names the exit that ended the run"
    );
}

// ── Issue #49: `--config <path>` supplies the whole run config, and   ──
// ── `RINE_STATE_DIR` relocates rine's whole state tree                ──

/// The scratch pair every relocated run names: a scratch HOME that must stay
/// empty, and the scratch root that holds the state tree instead of `~/.rine`.
fn scratch_envs<'a>(home: &'a Path, root: &'a Path) -> [(&'a str, &'a str); 2] {
    [
        (
            "HOME",
            home.to_str().expect("a temp path that is plain UTF-8"),
        ),
        (
            "RINE_STATE_DIR",
            root.to_str().expect("a temp path that is plain UTF-8"),
        ),
    ]
}

/// The one app state directory under a scratch root's `apps`, read rather
/// than rederived: the x86 helper's 32-bit std hashes the guest path to
/// different bytes than the harness's own build (see the test above).
fn single_app_state_dir(root: &Path) -> std::path::PathBuf {
    let apps = root.join("apps");
    let mut dirs: Vec<_> = std::fs::read_dir(&apps)
        .unwrap_or_else(|error| {
            panic!(
                "{} must hold the relocated app state: {error}",
                apps.display()
            )
        })
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(
        dirs.len(),
        1,
        "one guest run makes one app state directory under {apps:?}"
    );
    dirs.remove(0)
}

/// The registry JSON names inside one app state directory: the per-version
/// state the config's spoofed Windows version keys.
fn registry_json_files(app_state_dir: &Path) -> Vec<String> {
    std::fs::read_dir(app_state_dir)
        .unwrap_or_else(|error| panic!("{} must be listable: {error}", app_state_dir.display()))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("registry-") && name.ends_with(".json"))
        .collect()
}

#[test]
fn a_scratch_root_holds_the_state_a_plain_run_creates() {
    // The whole state tree — the app state directory, the per-version
    // registry JSON, and the default run record destination — hangs off the
    // scratch root `RINE_STATE_DIR` names, for both runtimes.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 scratch lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("exit_code");
    let home = unique_temp_dir("scratch-home");
    let root = unique_temp_dir("scratch-root");
    let output = run_rine_with_env(&guest, &[], &scratch_envs(&home, &root));

    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The scratch HOME stays empty: no state tree hangs off it at all.
    assert!(
        !home.join(".rine").exists(),
        "the scratch home must hold no state tree under {}",
        home.display()
    );

    // The default record destination and the registry JSON both land under
    // the scratch root.
    let app_state_dir = single_app_state_dir(&root);
    let record = record_in_file(&app_state_dir.join(RECORD_FILE_NAME));
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42)
    );
    assert_eq!(
        registry_json_files(&app_state_dir),
        vec!["registry-win11.json".to_owned()],
        "the default config's registry JSON lands under the scratch root"
    );
}

#[test]
fn a_scratch_root_holds_the_drive_state_a_guest_writes() {
    // The filesystem `default_root` fallback sits under the state root: a
    // guest writing a `C:\` file lands inside the scratch root, and the
    // scratch HOME never sees a drive tree (issue #49).
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 drive lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("drive_write");
    let home = unique_temp_dir("drive-home");
    let root = unique_temp_dir("drive-root");
    // A migrated state tree already carries its drive roots; relocation does
    // not invent them. Pre-seed `drives/c` under the scratch root and prove
    // the guest's `C:\` open lands there.
    std::fs::create_dir_all(root.join("drives").join("c"))
        .expect("the scratch drive root must be creatable");
    let output = run_rine_with_env(&guest, &[], &scratch_envs(&home, &root));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the guest must report its drive write, stderr: {stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("drive write ok"),
        "the guest must read back its drive file, stdout: {stdout}"
    );

    let probe = root.join("drives").join("c").join("drive_probe.txt");
    assert_eq!(
        std::fs::read_to_string(&probe).unwrap_or_else(|error| panic!(
            "{} must hold the guest's file: {error}",
            probe.display()
        )),
        "drive probe",
        "the drive file lives under the scratch root"
    );
    assert!(
        !home.join(".rine").exists(),
        "the scratch home must hold no drive state under {}",
        home.display()
    );
}

#[test]
fn a_named_config_file_supplies_the_whole_run_config() {
    // `--config <path>`: the named file IS the run's AppConfig, and the run
    // is hermetic (issue #50): it persists no per-app state at all and
    // reads none, so its in-memory registry store answers from the named
    // file's spoofed version without ever keying a JSON file.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 config lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("registry_probe");
    let home = unique_temp_dir("named-config-home");
    let root = unique_temp_dir("named-config-root");
    let lane = unique_temp_dir("named-config-lane").join("lane.toml");
    let lane_bytes = "windows_version = \"win7\"\n";
    std::fs::write(&lane, lane_bytes).expect("the named config file must be writable");

    let record_path = unique_temp_dir("named-config-record").join("run.json");
    let scratch = scratch_envs(&home, &root);
    let mut envs: Vec<(&str, &str)> = scratch.to_vec();
    envs.push((
        "RINE_RUN_RECORD",
        record_path
            .to_str()
            .expect("a temp path that is plain UTF-8"),
    ));
    let output = run_rine_with_env(
        &guest,
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &envs,
    );

    assert_eq!(
        output.status.code(),
        Some(0),
        "the guest must reach its registry probe, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The probe guest's registry state survives for its own run …
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("marker: absent"),
        "the first hermetic run inherits nothing: {stdout}"
    );

    // The record names the file the run read, and hashes that file's bytes.
    let record = record_in_file(&record_path);
    assert_eq!(
        field(&record, "config", "path").and_then(Value::as_str),
        Some(lane.to_str().expect("the named config path is plain ASCII")),
    );
    assert_eq!(
        field(&record, "config", "sha256").and_then(Value::as_str),
        Some(digest_of(lane_bytes.as_bytes()).as_str()),
        "the digest covers the named file's bytes"
    );

    // The hermetic run leaves no state tree at all: not an app state
    // directory under the scratch root, not a registry JSON beside it, not
    // a config.toml the run never consulted.
    assert!(
        !root.join("apps").exists(),
        "a `--config` run writes no app state under the scratch root"
    );
    assert!(
        !home.join(".rine").exists(),
        "a `--config` run writes no state under the pristine home"
    );
}

#[test]
fn a_named_config_file_outranks_the_per_app_config_file() {
    // The per-app config.toml does exist here, spelling a different version:
    // the named file still supplies the whole run config (issue #49), and
    // its version keys the hermetic run's in-memory store while the seed
    // keeps every byte (issue #50).
    if fixture_arch() != "x64" {
        return;
    }

    let guest = fixture("registry_probe");
    let home = unique_temp_dir("outrank-home");
    let root = unique_temp_dir("outrank-root");
    let app_state_dir = root.join("apps").join(rine_types::config::app_hash(&guest));
    std::fs::create_dir_all(&app_state_dir).expect("the seeded app state must be creatable");
    let per_app = app_state_dir.join("config.toml");
    std::fs::write(&per_app, "windows_version = \"win11\"\n")
        .expect("the per-app config file must be writable");

    let lane = unique_temp_dir("outrank-lane").join("lane.toml");
    std::fs::write(&lane, "windows_version = \"win7\"\n")
        .expect("the named config must be writable");

    let record_path = unique_temp_dir("outrank-record").join("run.json");
    let mut envs: Vec<(&str, &str)> = scratch_envs(&home, &root).to_vec();
    envs.push((
        "RINE_RUN_RECORD",
        record_path
            .to_str()
            .expect("a temp path that is plain UTF-8"),
    ));
    let output = run_rine_with_env(
        &guest,
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &envs,
    );

    assert_eq!(
        output.status.code(),
        Some(0),
        "the guest must reach its registry probe, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The named file supplied the run: the record's config digest covers
    // the named file's bytes, not the seeded per-app file's.
    let record = record_in_file(&record_path);
    assert_eq!(
        field(&record, "config", "path").and_then(Value::as_str),
        Some(lane.to_str().expect("the named config path is plain ASCII")),
        "the named file, not the seeded per-app file, supplied the run config"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("marker: absent"),
        "the hermetic run inherits nothing beside the seeded state: {stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(&per_app).expect("the per-app config file stays readable"),
        "windows_version = \"win11\"\n",
        "the run leaves the per-app config file's bytes alone"
    );
    assert!(
        registry_json_files(&app_state_dir).is_empty(),
        "a hermetic run writes no registry JSON beside the seeded state"
    );
}

// ── Issue #50: a hermetic run persists nothing ────────────────────────────

#[test]
fn a_hermetic_run_persists_no_state_and_inherits_no_state() {
    // A run whose config arrives by flag leaves nothing under a pristine
    // `HOME`: no `.rine` tree, no config.toml, no registry JSON. Two runs
    // of one guest cannot inherit the other's registry value either way,
    // because no file backs the value.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 hermetic lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("registry_probe");
    let home = unique_temp_dir("hermetic-home");
    let lane = unique_temp_dir("hermetic-lane").join("lane.toml");
    std::fs::write(&lane, "windows_version = \"win11\"\n")
        .expect("the named config file must be writable");
    let record_dir = unique_temp_dir("hermetic-record");

    // A plain run first, so a hermetic run has an earlier marker to (not)
    // inherit: the marker the plain run wrote has no file to hide behind,
    // and the plain run keeps the registry JSON it persists (issue #50
    // leaves non-hermetic runs exactly as they were).
    let plain_home = unique_temp_dir("hermetic-plain-home");
    let plain_root = unique_temp_dir("hermetic-plain-root");
    let plain = run_rine_with_env(&guest, &[], &scratch_envs(&plain_home, &plain_root));
    assert_eq!(
        plain.status.code(),
        Some(0),
        "a plain run still runs its guest, stderr: {}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain_stdout = String::from_utf8_lossy(&plain.stdout).into_owned();
    assert!(
        plain_stdout.contains("marker: absent"),
        "a plain run inherits no marker either: {plain_stdout}"
    );
    let plain_app_state = single_app_state_dir(&plain_root);
    assert!(
        !registry_json_files(&plain_app_state).is_empty(),
        "a plain run keeps the registry JSON it persists"
    );

    let mut probes = Vec::new();
    for run in 0..2 {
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
                    record_dir
                        .to_str()
                        .expect("a temp path that is plain UTF-8"),
                ),
            ],
        );
        assert_eq!(
            output.status.code(),
            Some(0),
            "hermetic run {run} must reach its guest, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            stdout.contains("marker: absent"),
            "hermetic run {run} may not see the marker an earlier run wrote: {stdout}"
        );
        probes.push(stdout);
    }

    // The explicit destination takes the record on every run.
    let record = record_in_file(&record_dir.join(RECORD_FILE_NAME));
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(0)
    );

    // The temp-`HOME` assertion: no state tree hangs off the home at all.
    assert!(
        !home.join(".rine").exists(),
        "a hermetic run writes no state under {}",
        home.display()
    );
}

#[test]
fn a_hermetic_run_without_an_explicit_record_destination_names_the_variable() {
    // The per-app record fallback is refused: the run fails with a
    // diagnostic naming `RINE_RUN_RECORD` rather than writing the state a
    // hermetic run must never create. Unset and empty both name no
    // destination, and both refusals leave the pristine home untouched.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 refusal lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("exit_code");
    let home = unique_temp_dir("hermetic-refusal-home");
    let lane = unique_temp_dir("hermetic-refusal-lane").join("lane.toml");
    std::fs::write(&lane, "windows_version = \"win11\"\n")
        .expect("the named config file must be writable");

    for empty in [None, Some("")] {
        let mut envs: Vec<(&str, &str)> = vec![(
            "HOME",
            home.to_str().expect("a temp path that is plain UTF-8"),
        )];
        if let Some(value) = empty {
            envs.push(("RINE_RUN_RECORD", value));
        }
        let output = run_rine_with_env(
            &guest,
            &[
                "--config",
                lane.to_str().expect("a temp path that is plain UTF-8"),
            ],
            &envs,
        );

        assert_eq!(
            output.status.code(),
            Some(1),
            "the refusal must fail the run, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("RINE_RUN_RECORD"),
            "the diagnostic must name the destination variable: {stderr}"
        );
    }

    assert!(
        !home.join(".rine").exists(),
        "a refused hermetic run writes no state under {}",
        home.display()
    );
}

#[test]
fn a_hermetic_run_stages_its_record_on_the_failed_exit_path_too() {
    // A hermetic run stages the record there on every exit path: the run
    // that import resolution sinks writes its record at the explicit
    // destination, through the launcher's failure exit. The x86 lane drives
    // this through the helper runtime, which stages before its own import
    // resolution.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 refusal lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let guest = fixture("unimplemented_import");
    let home = unique_temp_dir("hermetic-failed-home");
    let lane = unique_temp_dir("hermetic-failed-lane").join("lane.toml");
    std::fs::write(&lane, "windows_version = \"win11\"\n")
        .expect("the named config file must be writable");
    let record_dir = unique_temp_dir("hermetic-failed-record");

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
                record_dir
                    .to_str()
                    .expect("a temp path that is plain UTF-8"),
            ),
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(1),
        "a run that import resolution sinks answers with its failure exit, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let record = record_in_file(&record_dir.join(RECORD_FILE_NAME));
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(1),
        "the failed run stamps the code it ended with"
    );

    assert!(
        !home.join(".rine").exists(),
        "a failed hermetic run writes no state under {}",
        home.display()
    );
}

#[test]
fn an_x86_run_without_a_destination_keeps_the_record_in_the_app_state_directory() {
    // The launcher routes by value, and an unset destination means the run's
    // own app state directory for both runtimes.
    if fixture_arch() != "x86" {
        return;
    }
    let Some(_helper) = x86_helper() else {
        panic!(
            "the x86 record lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    };

    let guest = fixture("exit_code");
    let home = unique_temp_dir("x86-default-home");
    let output = run_rine_with_env(
        &guest,
        &[],
        &[(
            "HOME",
            home.to_str().expect("a temp path that is plain UTF-8"),
        )],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "the guest's exit code must reach the harness, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The helper keys the app state directory by a hash its own 32-bit build
    // computes over the guest path, and that key is not the harness's: i686
    // std hashes a path to different bytes than x86_64 std. The run leaves one
    // app state directory behind, so the assertion reads that directory
    // instead of rederiving the key.
    let app_state_dir = home.join(".rine").join("apps");
    let mut app_dirs: Vec<_> = std::fs::read_dir(&app_state_dir)
        .unwrap_or_else(|error| {
            panic!(
                "{} must hold the app state: {error}",
                app_state_dir.display()
            )
        })
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(
        app_dirs.len(),
        1,
        "one guest run makes one app state directory"
    );
    let record = record_in_file(&app_dirs.remove(0).join(RECORD_FILE_NAME));
    assert_eq!(
        record.get("schema").and_then(Value::as_str),
        Some("rine-run-record/v1")
    );
    assert_eq!(
        field(&record, "rine", "host_triple").and_then(Value::as_str),
        Some("i686-unknown-linux-gnu")
    );
    assert_eq!(
        field(&record, "outcome", "exit_code").and_then(Value::as_i64),
        Some(42)
    );
}
