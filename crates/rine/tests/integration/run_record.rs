//! Issue #10: a native x64 run writes its run record where
//! `RINE_RUN_RECORD` says. The process seam spawns the built launcher against a
//! fixture, so the assertions read the record the way the environment
//! variable's reader does.

use serde_json::Value;
use std::path::Path;

use crate::common::{fixture, fixture_arch, run_rine_with_env, unique_temp_dir};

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
