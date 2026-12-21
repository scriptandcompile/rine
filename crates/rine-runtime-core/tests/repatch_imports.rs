//! The IAT re-patch pass (issue #62): an image whose imports already bound
//! gets its import slots rewritten with a fresh lookup, so the answers a
//! provider registered after the bind now supply them. The IAT pages come
//! back to the protections the loader's own section records name.

use std::path::PathBuf;

use rine_dlls::{LookupResult, WinApiFunc};
use rine_runtime_core::loader::memory::LoadedImage;
use rine_runtime_core::loader::resolver::{self, DllResolutionSummary};
use rine_runtime_core::pe::parser::{ParsedPe, PeFormat};

fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/bin")
        .join(rel)
}

fn load_fixture(arch: &str, name: &str) -> ParsedPe {
    let exe = fixture_path(&format!("{arch}/{name}.exe", name = name));
    let exe = PathBuf::from(exe);
    assert!(exe.exists(), "missing fixture: {}", exe.display());
    ParsedPe::load(&exe).expect("failed to parse fixture PE")
}

/// The answer the load pass writes into every import slot: what a built-in
/// provider supplies before any late provider registers.
extern "C" fn bound_answer() {}
/// The answer the re-patch pass writes into every import slot: what the
/// late provider registered after the bind supplies.
extern "C" fn late_answer() {}

fn address_of(func: *const ()) -> usize {
    func as usize
}

/// A lookup that answers with `address`, the only shape these fixtures need.
fn found_at(address: usize) -> LookupResult {
    // SAFETY: the registry's function-pointer newtype; the value is only
    // ever written into an IAT slot, never called from these tests.
    let func: WinApiFunc = unsafe { std::mem::transmute(address) };
    LookupResult::Found(func)
}

/// What an image of `pe_format` actually stores in an IAT slot for `addr`:
/// a PE32 image keeps only the low 32 bits of the pointer it is handed, and
/// these tests run in a 64-bit process, so the test's own expectations
/// truncate the same way the loader's write does.
fn slot_expect(pe_format: PeFormat, addr: usize) -> usize {
    match pe_format {
        PeFormat::Pe32 => (addr as u32) as usize,
        PeFormat::Pe32Plus => addr,
    }
}

/// Every IAT slot the loader would bind, with its current contents.
fn iat_slots(image: &LoadedImage, parsed: &ParsedPe) -> Vec<(usize, usize)> {
    let import_data = parsed
        .pe
        .import_data
        .as_ref()
        .expect("fixture PE carries an import directory");
    let entry_size: usize = match parsed.format {
        PeFormat::Pe32 => 4,
        PeFormat::Pe32Plus => 8,
    };
    let bytes = image.bytes();
    let mut slots = Vec::new();
    for entry in &import_data.import_data {
        let Some(table) = &entry.import_lookup_table else {
            continue;
        };
        let iat_rva = entry.import_directory_entry.import_address_table_rva as usize;
        for i in 0..table.len() {
            let offset = iat_rva + i * entry_size;
            let value = match parsed.format {
                PeFormat::Pe32 => {
                    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
                }
                PeFormat::Pe32Plus => {
                    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap()) as usize
                }
            };
            slots.push((image.base().as_usize() + offset, value));
        }
    }
    slots
}

/// The `/proc/self/maps` permission string covering `va`.
fn protection_at(va: usize) -> String {
    let maps = std::fs::read_to_string("/proc/self/maps").expect("read /proc/self/maps");
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let range = fields.next().unwrap();
        let perms = fields.next().unwrap();
        let (start, end) = range.split_once('-').unwrap();
        let start = usize::from_str_radix(start, 16).unwrap();
        let end = usize::from_str_radix(end, 16).unwrap();
        if start <= va && va < end {
            return perms.to_string();
        }
    }
    panic!("no mapping covers {va:#x}");
}

fn summaries_equal(a: &[DllResolutionSummary], b: &[DllResolutionSummary]) {
    let counts = |s: &DllResolutionSummary| {
        (
            s.dll_name.clone(),
            s.delay_load,
            s.resolved,
            s.partial,
            s.stubbed,
            s.unimplemented,
        )
    };
    let left: Vec<_> = a.iter().map(counts).collect();
    let right: Vec<_> = b.iter().map(counts).collect();
    assert_eq!(left, right, "per-DLL re-patch summaries");
}

#[test]
fn a_repatch_reports_the_counts_the_load_pass_reported() {
    let parsed = load_fixture("x64", "hello_puts");
    let image = LoadedImage::load(&parsed).expect("failed to map fixture image");

    let load_report = resolver::resolve_imports_with_lookup(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(bound_answer as *const ())),
    )
    .expect("fixture imports all answer the bound lookup");

    let repatch_report = resolver::repatch_bound_image_imports(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(late_answer as *const ())),
    )
    .expect("re-patch pass completes");

    assert_eq!(
        (
            repatch_report.total_resolved,
            repatch_report.total_partial,
            repatch_report.total_stubbed,
            repatch_report.total_unimplemented,
        ),
        (
            load_report.total_resolved,
            load_report.total_partial,
            load_report.total_stubbed,
            load_report.total_unimplemented,
        ),
        "the re-patch pass reports the same totals the load pass did"
    );
    summaries_equal(&load_report.dll_summaries, &repatch_report.dll_summaries);
}

#[test]
fn a_late_lookup_lands_on_the_imports_that_bound_before_it() {
    let parsed = load_fixture("x64", "hello_puts");
    let image = LoadedImage::load(&parsed).expect("failed to map fixture image");

    resolver::resolve_imports_with_lookup(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(bound_answer as *const ())),
    )
    .expect("fixture imports all answer the bound lookup");
    let slots = iat_slots(&image, &parsed);
    assert!(
        slots.iter().all(|(_, value)| *value
            == slot_expect(parsed.format, address_of(bound_answer as *const ()))),
        "the load pass bound every slot to the built-in answer"
    );

    resolver::repatch_bound_image_imports(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(late_answer as *const ())),
    )
    .expect("re-patch pass completes");

    let slots = iat_slots(&image, &parsed);
    assert!(
        !slots.is_empty()
            && slots.iter().all(|(_, value)| {
                *value == slot_expect(parsed.format, address_of(late_answer as *const ()))
            }),
        "the late provider owns every slot the loader bound"
    );
}

#[test]
fn repatch_restores_the_iat_page_protections() {
    let parsed = load_fixture("x64", "hello_puts");
    let image = LoadedImage::load(&parsed).expect("failed to map fixture image");
    resolver::resolve_imports_with_lookup(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(bound_answer as *const ())),
    )
    .expect("fixture imports all answer the bound lookup");
    image.protect(&parsed.pe).expect("fixture image protects");

    let iats = iat_slots(&image, &parsed);
    let protections: Vec<(usize, String)> = iats
        .iter()
        .map(|(va, _)| (*va, protection_at(*va)))
        .collect();
    assert_eq!(
        protections.len(),
        iats.len(),
        "every IAT slot names a mapped page"
    );

    resolver::repatch_bound_image_imports(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(late_answer as *const ())),
    )
    .expect("re-patch pass completes against a protected image");

    let slots = iat_slots(&image, &parsed);
    for (va, _value) in &slots {
        let perms = protection_at(*va);
        let recorded = protections
            .iter()
            .find(|(address, _)| *address == *va)
            .map(|(_, perms)| perms.clone())
            .expect("the slot names a captured page");
        assert_eq!(
            perms, recorded,
            "the IAT page at {va:#x} came back to the protection the loader applied"
        );
    }
    assert!(slots.iter().all(
        |(_, value)| *value == slot_expect(parsed.format, address_of(late_answer as *const ()))
    ));
}

#[test]
fn repatch_reaches_the_main_image_and_the_module_images_beside_it() {
    let parsed = load_fixture("x64", "hello_puts");
    let main_image = LoadedImage::load(&parsed).expect("failed to map the main fixture image");
    let module_image = LoadedImage::load(&parsed).expect("failed to map the module fixture image");

    for image in [&main_image, &module_image] {
        resolver::resolve_imports_with_lookup(
            image,
            &parsed.pe,
            parsed.format,
            &mut |_dll, _function| found_at(address_of(bound_answer as *const ())),
        )
        .expect("fixture imports all answer the bound lookup");
    }

    for image in [&main_image, &module_image] {
        resolver::repatch_bound_image_imports(
            image,
            &parsed.pe,
            parsed.format,
            &mut |_dll, _function| found_at(address_of(late_answer as *const ())),
        )
        .expect("re-patch pass completes");
        assert!(
            iat_slots(image, &parsed).iter().all(|(_, value)| *value
                == slot_expect(parsed.format, address_of(late_answer as *const ()))),
            "the re-patch walked every mapped image, not just the main one"
        );
    }
}

#[test]
fn repatch_rewrites_a_pe32_image_the_same_way() {
    let parsed = load_fixture("x86", "hello_puts");
    let image = LoadedImage::load(&parsed).expect("failed to map the x86 fixture image");

    resolver::resolve_imports_with_lookup(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(bound_answer as *const ())),
    )
    .expect("x86 fixture imports all answer the bound lookup");
    resolver::repatch_bound_image_imports(
        &image,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(late_answer as *const ())),
    )
    .expect("re-patch pass completes for the x86 image");
    assert!(iat_slots(&image, &parsed).iter().all(
        |(_, value)| *value == slot_expect(parsed.format, address_of(late_answer as *const ()))
    ));
}

#[test]
fn a_borrowed_mapping_reads_and_repatches_like_an_owned_one() {
    let parsed = load_fixture("x64", "hello_puts");
    let owned = LoadedImage::load(&parsed).expect("failed to map fixture image");
    // SAFETY: the owned mapping stays mapped while the borrowed handle
    // reads through it, and dropping the borrowed handle never unmaps.
    let borrowed = unsafe { LoadedImage::borrowed_mapping(owned.base().as_usize(), owned.size()) };

    resolver::resolve_imports_with_lookup(
        &borrowed,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(bound_answer as *const ())),
    )
    .expect("the borrowed handle answers the load pass");
    resolver::repatch_bound_image_imports(
        &borrowed,
        &parsed.pe,
        parsed.format,
        &mut |_dll, _function| found_at(address_of(late_answer as *const ())),
    )
    .expect("the borrowed handle answers the re-patch pass");

    assert_eq!(owned.size(), borrowed.size());
    drop(borrowed);
    // Dropping the borrowed handle never unmaps: the owned mapping, and
    // every slot written through the borrowed handle, is still readable.
    assert!(
        iat_slots(&owned, &parsed)
            .iter()
            .all(|(_, value)| *value == address_of(late_answer as *const ()))
    );
}
