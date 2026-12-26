//! The exit-time snapshot manifest lane (issue #100, roadmap R11a): a
//! fixture guest's run writes its snapshot files, and the manifest read
//! off disk names the mapped image's *field map* — `{name, offset, size}`
//! rows, region-relative, beside the `PE Image` region row the run
//! tracked for it. Issue #103 (roadmap R11d) taught the x86 helper to
//! track the image and fake-block rows too, so both arches' manifests
//! carry these rows now. The rows are descriptors: the manifest already
//! points at the bytes blob, so no row names guest bytes (the bytes lane
//! rule).

use serde_json::Value;

use rine_channel::DevEvent;

use super::common::{fixture_arch, run_captured, Capture};

/// Read the exit-time snapshot files the run streamed: the parsed
/// manifest and the bytes blob its region rows point into, with the
/// snapshot directory removed once both are in hand.
fn snapshot_files(capture: &Capture) -> (Value, Vec<u8>) {
    let Some((json_path, bin_path)) = capture.events.iter().find_map(|event| match event {
        DevEvent::MemorySnapshotReady {
            json_path,
            bin_path,
            ..
        } => Some((json_path.clone(), bin_path.clone())),
        _ => None,
    }) else {
        panic!(
            "the run streamed its exit-time snapshot row, exit {:?}",
            capture.exit_code
        );
    };
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(&json_path).expect("the manifest JSON the row names"),
    )
    .expect("the manifest parses");
    let blob = std::fs::read(&bin_path).expect("the bytes blob the manifest rows point into");
    let _ = std::fs::remove_dir_all(std::path::Path::new(&json_path).parent().unwrap());
    (manifest, blob)
}

#[test]
fn the_exit_time_manifest_names_the_mapped_images_field_map() {
    // Issue #103 (roadmap R11d): both arches now name the mapped image's
    // region row. Under the x86 pass the i686 helper maps the image, so
    // its rows ride the alloc traffic and the snapshot it writes from its
    // own store. A stale prebuilt i686 helper answers the x86 pass with
    // no image row at all: rebuild it (`cargo build -p rine32 --target
    // i686-unknown-linux-gnu`, or `./scripts/build-integration-prereqs.sh`)
    // before chasing a failure here.
    let capture = run_captured("hello_puts");

    // The alloc traffic the run streamed carries the map beside the
    // region record, and the manifest row on disk carries the same map
    // beside the region row: both lanes ride it, and neither names bytes.
    let streamed = capture
        .events
        .iter()
        .find_map(|event| match event {
            DevEvent::MemoryAllocated {
                source, field_map, ..
            } if source == "PE Image" => Some(field_map.clone()),
            _ => None,
        })
        .expect("the run's image row streamed alloc traffic");
    assert!(
        !streamed.is_empty(),
        "the PE Image alloc traffic carries the field map the loader computed"
    );

    let (manifest, blob) = snapshot_files(&capture);
    let image = manifest["regions"]
        .as_array()
        .expect("manifest region rows")
        .iter()
        .find(|row| row["source"] == "PE Image")
        .expect("the mapped image's region row");
    // The chunk lane reads a region out of the blob by its row's
    // `file_offset` and size, so the row's bytes have to land there —
    // the DOS header's `MZ` magic says the image's bytes really ride it.
    let file_offset = image["file_offset"]
        .as_u64()
        .expect("the row's offset into the bytes blob");
    let size = image["size"].as_u64().expect("region size");
    assert!(
        file_offset + size <= blob.len() as u64,
        "the blob holds the whole region, so the dashboard's chunk read lands inside it"
    );
    let region_start = file_offset as usize;
    assert_eq!(
        &blob[region_start..region_start + 2],
        b"MZ",
        "the snapshot blob carries the mapped image's bytes, DOS header first"
    );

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
    assert_eq!(
        field_map[0]["offset"], 0,
        "the image's first field starts at its base"
    );
    assert_eq!(
        field_map[0]["size"], 0x40,
        "the DOS header spans the region's first 0x40 bytes"
    );
}

#[test]
fn the_exit_time_manifest_names_the_fake_block_regions_and_their_field_maps() {
    // Issue #102 (roadmap R11c) landed the shape and issue #103 (roadmap
    // R11d) the x86 branch: both arches grow `Fake TEB` and `Fake PEB`
    // region rows beside their fake-block records, so the manifest names
    // both blocks and the written fields' map — spelled with the arch's
    // own pointer widths and offsets.
    let capture = run_captured("hello_puts");
    let (manifest, blob) = snapshot_files(&capture);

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
    // The fields pinned against the threading layer's layout constants,
    // spelled with the arch's own pointer widths and offsets: x64 names
    // StackBase 0x08, StackLimit 0x10, the self-pointer at 0x30 and the
    // PEB pointer at 0x60, 8 bytes wide; x86 names them 0x04, 0x08, 0x18
    // and 0x30, 4 wide.
    let (arch_lane, expected): (&str, Vec<(&str, u64, u64)>) = if fixture_arch() == "x86" {
        (
            "x86",
            vec![
                ("StackBase", 0x04, 4),
                ("StackLimit", 0x08, 4),
                ("SelfPointer", 0x18, 4),
                ("PebPointer", 0x30, 4),
            ],
        )
    } else {
        (
            "x64",
            vec![
                ("StackBase", 0x08, 8),
                ("StackLimit", 0x10, 8),
                ("SelfPointer", 0x30, 8),
                ("PebPointer", 0x60, 8),
            ],
        )
    };
    assert_eq!(
        pins, expected,
        "the four written fields, pinned against the {arch_lane} spelling of the threading layout constants"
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

    // The block bytes ride the snapshot blob, and the field map names
    // where the written fields land: the TEB's PebPointer field, read
    // out of the blob at its row's `file_offset` plus the descriptor's
    // offset, carries the process block's own address — the chunk lane
    // reads the field right off the map.
    let file_offset = teb["file_offset"]
        .as_u64()
        .expect("the row's offset into the bytes blob") as usize;
    let peb_pointer = field_map
        .iter()
        .find(|field| field["name"] == "PebPointer")
        .expect("the TEB field map names the written PEB pointer");
    let pointer_offset =
        file_offset + peb_pointer["offset"].as_u64().expect("field offset") as usize;
    let pointer_size = peb_pointer["size"].as_u64().expect("field size") as usize;
    assert!(
        pointer_offset + pointer_size <= blob.len(),
        "the written field lands inside the blob the chunk lane reads"
    );
    let mut written_peb = [0u8; 8];
    written_peb[..pointer_size]
        .copy_from_slice(&blob[pointer_offset..pointer_offset + pointer_size]);
    let written_peb = u64::from_le_bytes(written_peb);
    assert_eq!(
        written_peb,
        peb["address"]
            .as_u64()
            .expect("the process block's address"),
        "the blob carries the PEB pointer the install site wrote, named by the \
         {arch_lane} field map",
    );
}
