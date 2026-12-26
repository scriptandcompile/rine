//! The exit-time snapshot manifest lane (issue #100, roadmap R11a): a
//! fixture guest's run writes its snapshot files, and the manifest read
//! off disk names the mapped image's *field map* — `{name, offset, size}`
//! rows, region-relative, beside the `PE Image` region row the launcher
//! tracked for it. The rows are descriptors: the manifest already points
//! at the bytes blob, so no row names guest bytes (the bytes lane rule).

use serde_json::Value;

use rine_channel::DevEvent;

use super::common::{fixture_arch, run_captured};

#[test]
fn the_exit_time_manifest_names_the_mapped_images_field_map() {
    // The lane pins the launcher's `PE Image` row; under the x86 pass the
    // helper maps its guest's image but names no region row for it yet,
    // and the helper's image rows ride issue #103 (roadmap R11d).
    if fixture_arch() != "x64" {
        return;
    }
    let capture = run_captured("hello_puts");
    let Some(json_path) = capture
        .events
        .iter()
        .find_map(|event| match event {
            DevEvent::MemorySnapshotReady { json_path, .. } => Some(json_path.clone()),
            _ => None,
        })
    else {
        panic!(
            "the run streamed its exit-time snapshot row, exit {:?}",
            capture.exit_code
        );
    };

    // The alloc traffic the launcher streamed carries the map beside the
    // region record, and the manifest row on disk carries the same map
    // beside the region row: both lanes ride it, and neither names bytes.
    let streamed = capture
        .events
        .iter()
        .find_map(|event| match event {
            DevEvent::MemoryAllocated {
                source, field_map, ..
            } if source == "PE Image" =>
            {
                Some(field_map.clone())
            }
            _ => None,
        })
        .expect("the launcher's image row streamed alloc traffic");
    assert!(
        !streamed.is_empty(),
        "the PE Image alloc traffic carries the field map the loader computed"
    );

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(&json_path).expect("the manifest JSON the row names"),
    )
    .expect("the manifest parses");
    let _ = std::fs::remove_dir_all(std::path::Path::new(&json_path).parent().unwrap());

    let image = manifest["regions"]
        .as_array()
        .expect("manifest region rows")
        .iter()
        .find(|row| row["source"] == "PE Image")
        .expect("the mapped image's region row");
    let field_map = image["field_map"]
        .as_array()
        .expect("the region row names its field map");

    let names: Vec<&str> = field_map
        .iter()
        .map(|row| row["name"].as_str().expect("a named field"))
        .collect();
    assert_eq!(
        &names[..5],
        [
            "DOS header",
            "PE signature",
            "COFF file header",
            "Optional header",
            "Data directories",
        ],
        "the header fields the loader read at map time, in layout order"
    );

    let size = image["size"].as_u64().expect("region size");
    let mut previous_offset = 0u64;
    let mut region_end = 0u64;
    for row in field_map {
        let mut keys: Vec<&str> = row
            .as_object()
            .expect("a field row")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            ["name", "offset", "size"],
            "a descriptor row spells exactly name, offset and size: no guest byte rides it"
        );
        let offset = row["offset"].as_u64().expect("field offset");
        let field_size = row["size"].as_u64().expect("field size");
        // Rows overlap on purpose — the data-directory table lives inside
        // the optional header — so the rows only owe nondecreasing offsets
        // and containment in the region.
        assert!(offset >= previous_offset, "rows arrive in layout order");
        previous_offset = offset;
        region_end = region_end.max(offset + field_size);
    }
    assert!(
        region_end <= size,
        "a field row stays inside the region the manifest names"
    );
    assert_eq!(field_map[0]["offset"], 0, "the image's first field starts at its base");
    assert_eq!(field_map[0]["size"], 0x40, "the DOS header spans the region's first 0x40 bytes");
}

#[test]
fn the_exit_time_manifest_names_the_fake_block_regions_and_their_field_maps() {
    // Issue #102 (roadmap R11c): the threading layer's install site grows
    // region rows for its fake blocks, so the manifest names both blocks
    // and the written fields' map. Under the x86 pass the helper records
    // no rows for its own blocks yet, and the helper's rows ride issue
    // #103 (roadmap R11d).
    if fixture_arch() != "x64" {
        return;
    }
    let capture = run_captured("hello_puts");
    let Some(json_path) = capture
        .events
        .iter()
        .find_map(|event| match event {
            DevEvent::MemorySnapshotReady { json_path, .. } => Some(json_path.clone()),
            _ => None,
        })
    else {
        panic!(
            "the run streamed its exit-time snapshot row, exit {:?}",
            capture.exit_code
        );
    };
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(&json_path).expect("the manifest JSON the row names"),
    )
    .expect("the manifest parses");
    let _ = std::fs::remove_dir_all(std::path::Path::new(&json_path).parent().unwrap());

    let rows = manifest["regions"]
        .as_array()
        .expect("manifest region rows");
    let teb = rows
        .iter()
        .find(|row| row["source"] == "Fake TEB")
        .expect("the fake thread block joins the run's region rows");
    let field_map = teb["field_map"]
        .as_array()
        .expect("the TEB region row names its field map");
    let pins: Vec<(&str, u64, u64)> = field_map
        .iter()
        .map(|field| {
            (
                field["name"].as_str().expect("a named field"),
                field["offset"].as_u64().expect("field offset"),
                field["size"].as_u64().expect("field size"),
            )
        })
        .collect();
    assert_eq!(
        pins,
        [
            ("StackBase", 0x08, 8),
            ("StackLimit", 0x10, 8),
            ("SelfPointer", 0x30, 8),
            ("PebPointer", 0x60, 8),
        ],
        "the four written fields, pinned against the x64 spelling of the threading layout constants"
    );

    let peb = rows
        .iter()
        .find(|row| row["source"] == "Fake PEB")
        .expect("the zeroed process block keeps its region row, so its bytes stay viewable");
    let peb_map = peb["field_map"]
        .as_array()
        .expect("the PEB region row names its field map");
    assert!(
        peb_map.is_empty(),
        "the threading layer writes no field in the process block"
    );
}
