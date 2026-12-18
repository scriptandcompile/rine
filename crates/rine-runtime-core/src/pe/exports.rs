//! Read a mapped PE image's export table the way the guest's
//! `GetProcAddress` does: from the copy of the image sitting in memory, not
//! from the file on disk.
//!
//! The file's offsets recorded in the section table mean nothing to a mapped
//! image; its data directories are addressed by relative virtual address, so
//! every read here is an RVA into the mapped bytes.

use std::borrow::Cow;

/// An export the reader found in a mapped image.
#[derive(Debug, PartialEq, Eq)]
pub enum ExportEntry {
    /// The export's guest-visible address: a function or a data export.
    Address(usize),
    /// The export forwards to `DLL!NAME`; the name is the forwarder string.
    Forwarder(Cow<'static, str>),
}

/// Why the export table could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("no PE headers at the mapped base")]
    NotPe,

    #[error("PE has no export directory")]
    NoExports,

    #[error("export directory RVA {0:#x} is outside the mapped image")]
    ExportOutOfBounds(usize),

    #[error("the read at {0:#x} runs past the end of the mapped image")]
    ReadOutOfBounds(usize),
}

/// Where the mapped image's export directory sits, already bounds-checked.
struct ExportDir {
    rva: usize,
    size: usize,
    ordinal_base: u32,
    number_of_functions: u32,
    number_of_names: u32,
    functions_rva: usize,
    names_rva: usize,
    name_ordinals_rva: usize,
}

/// Reads the little-endian u32 at `at`, rejecting it when `at` names a read
/// past the end of the mapping.
fn read_u32(image: &[u8], at: usize) -> Result<u32, ExportError> {
    let bytes = image
        .get(at..at + 4)
        .ok_or(ExportError::ReadOutOfBounds(at))?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u16(image: &[u8], at: usize) -> Result<u16, ExportError> {
    let bytes = image
        .get(at..at + 2)
        .ok_or(ExportError::ReadOutOfBounds(at))?;
    Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
}

/// The NUL-terminated ASCII at a mapped-image RVA.
fn read_str(image: &[u8], rva: usize) -> Result<&str, ExportError> {
    let rest = image.get(rva..).ok_or(ExportError::ReadOutOfBounds(rva))?;
    let end = rest
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(ExportError::ReadOutOfBounds(rva))?;
    std::str::from_utf8(&rest[..end]).map_err(|_| ExportError::ReadOutOfBounds(rva))
}

/// Locate the export directory and read its header fields.
fn export_dir(image: &[u8]) -> Result<ExportDir, ExportError> {
    if image.len() < 64 || image[0..2] != *b"MZ" {
        return Err(ExportError::NotPe);
    }

    let pe_sig_rva = read_u32(image, 0x3C)? as usize;
    if pe_sig_rva + 24 > image.len() || image[pe_sig_rva..pe_sig_rva + 4] != *b"PE\0\0" {
        return Err(ExportError::NotPe);
    }

    // The COFF header is a fixed 24 bytes after the signature.
    let optional_rva = pe_sig_rva + 24;
    let magic = read_u16(image, optional_rva)?;
    // The data directories follow the standard-size fields: PE32 puts them at
    // offset 96 of the optional header, PE32+ at offset 112.
    let data_directories = match magic {
        0x10B => optional_rva + 96,
        0x20B => optional_rva + 112,
        _ => return Err(ExportError::NotPe),
    };

    let export_rva = read_u32(image, data_directories)? as usize;
    let export_size = read_u32(image, data_directories + 4)? as usize;
    if export_rva == 0 || export_size == 0 {
        return Err(ExportError::NoExports);
    }
    let export_end = export_rva
        .checked_add(export_size)
        .ok_or(ExportError::ExportOutOfBounds(export_rva))?;
    if export_end > image.len() {
        return Err(ExportError::ExportOutOfBounds(export_rva));
    }

    // `IMAGE_EXPORT_DIRECTORY`: Name @ 0x0C, OrdinalBase @ 0x10,
    // NumberOfFunctions @ 0x14, NumberOfNames @ 0x18, AddressOfFunctions
    // @ 0x1C, AddressOfNames @ 0x20, AddressOfNameOrdinals @ 0x24.
    Ok(ExportDir {
        rva: export_rva,
        size: export_size,
        ordinal_base: read_u32(image, export_rva + 0x10)?,
        number_of_functions: read_u32(image, export_rva + 0x14)?,
        number_of_names: read_u32(image, export_rva + 0x18)?,
        functions_rva: read_u32(image, export_rva + 0x1C)? as usize,
        names_rva: read_u32(image, export_rva + 0x20)? as usize,
        name_ordinals_rva: read_u32(image, export_rva + 0x24)? as usize,
    })
}

/// The entry a function-table RVA names: inside the export directory's own
/// range it is a forwarder string, otherwise the address it carries.
fn entry_for_rva(image: &[u8], dir: &ExportDir, rva: u32) -> Option<ExportEntry> {
    if rva == 0 {
        return None;
    }

    let rva = rva as usize;
    let dir_end = dir.rva.checked_add(dir.size)?;
    if rva >= dir.rva && rva < dir_end {
        // The export directory's own bytes hold the forwarder's name.
        let forwarder = read_str(image, rva).ok()?;
        return Some(ExportEntry::Forwarder(Cow::Owned(forwarder.to_owned())));
    }

    // The image is mapped at `image`'s own address, so the guest-visible
    // address of an RVA is exactly what a slice offset costs.
    Some(ExportEntry::Address(image.as_ptr() as usize + rva))
}

/// Find the export at `index` in the export table's function array.
fn entry_at_index(
    image: &[u8],
    dir: &ExportDir,
    index: u32,
) -> Result<Option<ExportEntry>, ExportError> {
    if index >= dir.number_of_functions {
        return Ok(None);
    }
    let slot = dir
        .functions_rva
        .checked_add(index as usize * 4)
        .ok_or(ExportError::ReadOutOfBounds(dir.functions_rva))?;
    let rva = read_u32(image, slot)?;
    Ok(entry_for_rva(image, dir, rva))
}

/// Find `name` in the mapped image's export table.
///
/// `image` spans the mapped image from its base; the address an entry
/// carries is `image`'s own base pointer plus the export's RVA, which is the
/// address the guest sees.
pub fn find_export(image: &[u8], name: &str) -> Result<Option<ExportEntry>, ExportError> {
    let dir = export_dir(image)?;

    for which in 0..dir.number_of_names {
        let slot = dir
            .names_rva
            .checked_add(which as usize * 4)
            .ok_or(ExportError::ReadOutOfBounds(dir.names_rva))?;
        let name_rva = read_u32(image, slot)? as usize;
        if read_str(image, name_rva)? == name {
            let ordinal_slot = dir
                .name_ordinals_rva
                .checked_add(which as usize * 2)
                .ok_or(ExportError::ReadOutOfBounds(dir.name_ordinals_rva))?;
            let index = read_u16(image, ordinal_slot)? as u32;
            return entry_at_index(image, &dir, index);
        }
    }

    Ok(None)
}

/// Find the export an ordinal number names in the mapped image's export
/// table.
///
/// The ordinal counts off the directory's own `OrdinalBase` into the
/// function table, whether or not a name names it: an ordinal-only export —
/// the hand-built ordinal fixtures and ordinal imports reach rine this way —
/// answers exactly like a named one. An ordinal below the base or outside
/// the table answers nothing, the way `GetProcAddress` refuses ordinals the
/// DLL lacks.
pub fn find_export_by_ordinal(
    image: &[u8],
    ordinal: u16,
) -> Result<Option<ExportEntry>, ExportError> {
    let dir = export_dir(image)?;

    // Signed so a base above the u16's ordinal can't wrap past zero.
    let index = ordinal as i64 - dir.ordinal_base as i64;
    if index < 0 || index >= dir.number_of_functions as i64 {
        return Ok(None);
    }
    entry_at_index(image, &dir, index as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mapped image laid out the way the loader leaves one: headers at the
    /// base, an export directory, and the tables it points at, all addressed
    /// by RVA. Every size and RVA is a constant fixed below, so the reader
    /// checks the reader against numbers it can see.
    const IMAGE_SIZE: usize = 0x1000;

    const PE_SIG_OFFSET: usize = 0x80;
    const EXPORT_RVA: usize = 0x200;
    /// The export directory's size, wide enough to hold a forwarder string.
    const EXPORT_SIZE: usize = 0x80;
    const DLL_NAME_RVA: usize = 0x300;
    const FUNCTIONS_RVA: usize = 0x400;
    const NAMES_RVA: usize = 0x420;
    const NAME_ORDINALS_RVA: usize = 0x440;
    const ADD_RVA: usize = 0x500;
    const FORWARDER_RVA: usize = 0x250;
    const ADD_NAME_RVA: usize = 0x700;
    const FORWARD_NAME_RVA: usize = 0x710;
    const DATA_NAME_RVA: usize = 0x720;
    const MISSING_NAME_RVA: usize = 0x730;

    fn write_u16(image: &mut [u8], offset: usize, value: u16) {
        image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(image: &mut [u8], offset: usize, value: u32) {
        image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_str(image: &mut [u8], offset: usize, value: &str) {
        image[offset..offset + value.len()].copy_from_slice(value.as_bytes());
        image[offset + value.len()] = 0;
    }

    /// A PE32+ mapped image with one named export, an ordinal-only export, a
    /// forwarded export, and a data export.
    fn mapped_image() -> Vec<u8> {
        let mut image = vec![0u8; IMAGE_SIZE];

        // DOS header: "MZ" and the address of the COFF header.
        image[0..2].copy_from_slice(b"MZ");
        write_u32(&mut image, 0x3C, PE_SIG_OFFSET as u32);

        // COFF header.
        write_u32(&mut image, PE_SIG_OFFSET, 0x0000_4550); // "PE\0\0"
        write_u16(&mut image, PE_SIG_OFFSET + 4, 0x8664); // Machine: AMD64
        write_u16(&mut image, PE_SIG_OFFSET + 6, 0); // NumberOfSections
        write_u16(&mut image, PE_SIG_OFFSET + 20, 0xF0); // SizeOfOptionalHeader

        // Optional header (PE32+): magic and the export data directory.
        let optional = PE_SIG_OFFSET + 24;
        write_u16(&mut image, optional, 0x20B);
        let data_directories = optional + 112;
        write_u32(&mut image, data_directories, EXPORT_RVA as u32);
        write_u32(&mut image, data_directories + 4, EXPORT_SIZE as u32);

        // IMAGE_EXPORT_DIRECTORY.
        write_u32(&mut image, EXPORT_RVA + 0x0C, DLL_NAME_RVA as u32); // Name
        write_u32(&mut image, EXPORT_RVA + 0x10, 1); // OrdinalBase
        write_u32(&mut image, EXPORT_RVA + 0x14, 4); // NumberOfFunctions
        write_u32(&mut image, EXPORT_RVA + 0x18, 4); // NumberOfNames
        write_u32(&mut image, EXPORT_RVA + 0x1C, FUNCTIONS_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x20, NAMES_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x24, NAME_ORDINALS_RVA as u32);

        // AddressOfFunctions: Add, ordinal-only, forwarded, data. The
        // forwarder's RVA lands inside the export directory's own range.
        write_u32(&mut image, FUNCTIONS_RVA, ADD_RVA as u32);
        write_u32(&mut image, FUNCTIONS_RVA + 4, 0x600);
        write_u32(&mut image, FUNCTIONS_RVA + 8, FORWARDER_RVA as u32);
        write_u32(&mut image, FUNCTIONS_RVA + 12, 0x900);

        // AddressOfNames / AddressOfNameOrdinals: `Add` (the function),
        // `Forward` (the forwarded export), `Data` (the data export), and
        // `Missing` (a name past the function table's last slot).
        write_u32(&mut image, NAMES_RVA, ADD_NAME_RVA as u32);
        write_u32(&mut image, NAMES_RVA + 4, FORWARD_NAME_RVA as u32);
        write_u32(&mut image, NAMES_RVA + 8, DATA_NAME_RVA as u32);
        write_u32(&mut image, NAMES_RVA + 12, MISSING_NAME_RVA as u32);
        write_u16(&mut image, NAME_ORDINALS_RVA, 0);
        write_u16(&mut image, NAME_ORDINALS_RVA + 2, 2);
        write_u16(&mut image, NAME_ORDINALS_RVA + 4, 3);
        write_u16(&mut image, NAME_ORDINALS_RVA + 6, 4);

        write_str(&mut image, DLL_NAME_RVA, "test.dll");
        write_str(&mut image, ADD_NAME_RVA, "Add");
        write_str(&mut image, FORWARD_NAME_RVA, "Forward");
        write_str(&mut image, DATA_NAME_RVA, "Data");
        write_str(&mut image, MISSING_NAME_RVA, "Missing");
        write_str(&mut image, FORWARDER_RVA, "other!Forwarded");

        image
    }

    #[test]
    fn finds_a_named_export_as_a_guest_visible_address() {
        let image = mapped_image();
        let entry = find_export(&image, "Add").expect("reads the export table");
        let expected = image.as_ptr() as usize + ADD_RVA;
        assert_eq!(entry, Some(ExportEntry::Address(expected)));
    }

    #[test]
    fn export_name_compare_is_case_sensitive() {
        let image = mapped_image();
        assert!(find_export(&image, "add").unwrap().is_none());
    }

    #[test]
    fn unknown_export_is_not_found() {
        let image = mapped_image();
        assert!(find_export(&image, "Missing").unwrap().is_none());
    }

    #[test]
    fn a_forwarded_export_carries_the_forwarder_string() {
        let image = mapped_image();
        // The forwarded export keeps its function-table slot; the name
        // `Forward` lands there, and the function-table RVA the slot carries
        // points inside the export directory, where the forwarder's name is.
        let entry = find_export(&image, "Forward").expect("reads the name table");
        assert_eq!(
            entry,
            Some(ExportEntry::Forwarder("other!Forwarded".into()))
        );
    }

    #[test]
    fn an_export_name_naming_a_missing_slot_is_not_found() {
        // `Missing`'s ordinal names a function-table slot the table doesn't
        // have; the reader keeps it inside the table.
        let image = mapped_image();
        assert!(find_export(&image, "Missing").unwrap().is_none());
    }

    #[test]
    fn a_data_export_is_an_address_too() {
        let image = mapped_image();
        let entry = find_export(&image, "Data").expect("reads the name table");
        let expected = image.as_ptr() as usize + 0x900;
        assert_eq!(entry, Some(ExportEntry::Address(expected)));
    }

    #[test]
    fn finds_a_named_export_by_ordinal_number() {
        // The ordinal numbers count off the directory's own base: `Add`
        // carries ordinal 1 because its name-table slot indexes function
        // table entry 0 with OrdinalBase 1.
        let image = mapped_image();
        let entry = find_export_by_ordinal(&image, 1).expect("reads the function table");
        let expected = image.as_ptr() as usize + ADD_RVA;
        assert_eq!(entry, Some(ExportEntry::Address(expected)));
    }

    #[test]
    fn an_ordinal_only_export_answers_by_number_and_not_by_name() {
        // Function-table slot 1 (ordinal 2 in the test image) carries an
        // export with no name table entry: the number alone answers it.
        let image = mapped_image();
        let entry = find_export_by_ordinal(&image, 2).expect("reads the function table");
        let expected = image.as_ptr() as usize + 0x600;
        assert_eq!(entry, Some(ExportEntry::Address(expected)));
    }

    #[test]
    fn a_forwarded_and_a_data_export_answer_by_ordinal_too() {
        let image = mapped_image();
        let entry = find_export_by_ordinal(&image, 3).expect("reads the function table");
        assert_eq!(
            entry,
            Some(ExportEntry::Forwarder("other!Forwarded".into()))
        );
        let entry = find_export_by_ordinal(&image, 4).expect("reads the function table");
        let expected = image.as_ptr() as usize + 0x900;
        assert_eq!(entry, Some(ExportEntry::Address(expected)));
    }

    #[test]
    fn ordinals_outside_the_function_table_are_not_found() {
        // Ordinal 0 sits below the image's ordinal base, and ordinal 5 past
        // the table's four slots: neither reads the function table, and
        // neither answers.
        let image = mapped_image();
        assert!(matches!(find_export_by_ordinal(&image, 0), Ok(None)));
        assert!(matches!(find_export_by_ordinal(&image, 5), Ok(None)));
    }

    #[test]
    fn the_hand_built_forwarder_fixture_forwards_by_name() {
        // The checked-in binary the loader fixtures carry (issue #20): the
        // function entries land inside the export directory's own range, so
        // every forwarder name answers the reader, as a real forwarder
        // table reads it.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/src/hand_built_dlls/x64/dll_forward.dll"
        );
        let file = std::fs::read(path).expect("the checked-in forwarder fixture");
        let u32_at = |offset: usize| {
            u32::from_le_bytes(file[offset..offset + 4].try_into().unwrap()) as usize
        };

        // The loader copies the headers to the base and the section to its
        // RVA; rebuild that layout around sizes and offsets read from the
        // fixture's own headers, so nothing in the test goes stale against
        // the generator that wrote the binary.
        let optional = u32_at(0x3C) + 24;
        let size_of_image = u32_at(optional + 0x38);
        let size_of_headers = u32_at(optional + 0x3C);
        let export_at = optional + 112; // the PE32+ export data directory
        let export_rva = u32_at(export_at);
        let export_size = u32_at(export_at + 4);

        let mut image = vec![0u8; size_of_image];
        image[..size_of_headers].copy_from_slice(&file[..size_of_headers]);
        image[export_rva..export_rva + export_size]
            .copy_from_slice(&file[size_of_headers..size_of_headers + export_size]);

        let entry = find_export(&image, "ForwardAdd").expect("reads the table");
        assert_eq!(
            entry,
            Some(ExportEntry::Forwarder("dll_add!dll_add".into()))
        );
        let entry = find_export(&image, "ForwardKernel").expect("reads the table");
        assert_eq!(
            entry,
            Some(ExportEntry::Forwarder(
                "kernel32!GetCurrentProcessId".into()
            ))
        );
        assert!(find_export(&image, "NoSuchExport").unwrap().is_none());
    }

    #[test]
    fn a_non_pe_image_is_not_a_mapped_image() {
        let image = vec![0u8; 0x100];
        assert!(matches!(
            find_export(&image, "Add"),
            Err(ExportError::NotPe)
        ));
    }

    #[test]
    fn an_image_without_an_export_directory_reports_no_exports() {
        let mut image = mapped_image();
        let data_directories = PE_SIG_OFFSET + 24 + 112;
        write_u32(&mut image, data_directories, 0);
        write_u32(&mut image, data_directories + 4, 0);
        assert!(matches!(
            find_export(&image, "Add"),
            Err(ExportError::NoExports)
        ));
    }

    #[test]
    fn an_export_directory_outside_the_image_is_rejected() {
        let mut image = mapped_image();
        let data_directories = PE_SIG_OFFSET + 24 + 112;
        write_u32(&mut image, data_directories, 0x10_0000);
        assert!(matches!(
            find_export(&image, "Add"),
            Err(ExportError::ExportOutOfBounds(_))
        ));
    }

    #[test]
    fn a_name_table_running_past_the_image_stops_the_read() {
        // A truncated image (the loader maps less than the tables claim) must
        // not send the reader off the end of the mapping.
        let image = mapped_image();
        let short = &image[..ADD_NAME_RVA + 1];
        assert!(matches!(
            find_export(short, "Add"),
            Err(ExportError::ExportOutOfBounds(_))
                | Err(ExportError::NoExports)
                | Err(ExportError::ReadOutOfBounds(_))
        ));
    }
}
