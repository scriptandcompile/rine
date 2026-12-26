//! The mapped image's field map (issue #100, roadmap R11a): a pure
//! computation beside the parse the loader already performs, turning the
//! headers it read at map time into a *field map* — `{name, offset, size}`
//! descriptors region-relative to the mapped image's base. The headers are
//! copied verbatim into the image base, so the file offsets *are* the region
//! offsets. The descriptors name no values: the snapshot viewer reads the
//! values out of the blob the manifest already points at, so the map carries
//! no guest bytes over the wire (the bytes lane rule).

use goblin::pe::PE;
use rine_types::dev_hooks::FieldMapDescriptor;

use crate::pe::parser::PeFormat;

/// The DOS header every image starts with, at the region's base.
const DOS_HEADER_SIZE: u64 = 0x40;
/// The "PE\0\0" signature the COFF file header follows.
const PE_SIGNATURE_SIZE: u64 = 4;
const COFF_FILE_HEADER_SIZE: u64 = 20;
/// One data-directory entry: the RVA/size pair, for both magic widths.
const DATA_DIRECTORY_SIZE: u64 = 8;
/// One section-table entry: the header that names a section.
const SECTION_TABLE_ENTRY_SIZE: u64 = 40;
/// Where each magic width's optional header holds the data-directory table.
const DATA_DIRECTORIES_OFFSET_PE32: u64 = 96;
const DATA_DIRECTORIES_OFFSET_PE64: u64 = 112;

/// Compute the mapped image's field map from the headers the loader
/// already parsed: the DOS header, the PE signature, the COFF file header,
/// the optional header for the width the magic names, the data-directory
/// table, and one descriptor per section-table entry naming the section.
/// The offsets are region-relative (issue #100, roadmap R11a).
pub fn image_field_map(pe: &PE<'_>, format: PeFormat) -> Vec<FieldMapDescriptor> {
    let e_lfanew = u64::from(pe.header.dos_header.pe_pointer);
    let size_of_optional = u64::from(pe.header.coff_header.size_of_optional_header);
    let optional_header_offset = e_lfanew
        + goblin::pe::header::SIZEOF_PE_MAGIC as u64
        + goblin::pe::header::SIZEOF_COFF_HEADER as u64;
    let data_directories_offset = match format {
        PeFormat::Pe32 => optional_header_offset + DATA_DIRECTORIES_OFFSET_PE32,
        PeFormat::Pe32Plus => optional_header_offset + DATA_DIRECTORIES_OFFSET_PE64,
    };
    let section_table_offset = optional_header_offset + size_of_optional;
    // The declared entry count, not the directories goblin kept: goblin
    // drops the empty slots, and the table's byte range spans all of them.
    let directory_count = pe
        .header
        .optional_header
        .as_ref()
        .map_or(0, |optional| {
            u64::from(optional.windows_fields.number_of_rva_and_sizes.min(16))
        });

    let mut map = vec![
        FieldMapDescriptor {
            name: "DOS header".to_owned(),
            offset: 0,
            size: DOS_HEADER_SIZE,
        },
        FieldMapDescriptor {
            name: "PE signature".to_owned(),
            offset: e_lfanew,
            size: PE_SIGNATURE_SIZE,
        },
        FieldMapDescriptor {
            name: "COFF file header".to_owned(),
            offset: e_lfanew + PE_SIGNATURE_SIZE,
            size: COFF_FILE_HEADER_SIZE,
        },
        FieldMapDescriptor {
            name: "Optional header".to_owned(),
            offset: optional_header_offset,
            size: size_of_optional,
        },
        FieldMapDescriptor {
            name: "Data directories".to_owned(),
            offset: data_directories_offset,
            size: DATA_DIRECTORY_SIZE * directory_count,
        },
    ];
    for (index, section) in pe.sections.iter().enumerate() {
        map.push(FieldMapDescriptor {
            name: section_name(section),
            offset: section_table_offset + SECTION_TABLE_ENTRY_SIZE * index as u64,
            size: SECTION_TABLE_ENTRY_SIZE,
        });
    }
    map
}

/// The section's name as the table entry spells it, trailing NULs trimmed.
/// An indirect long name (`/NNN`) is not walked into the string table: the
/// descriptor spells the entry's own eight bytes.
fn section_name(section: &goblin::pe::section_table::SectionTable) -> String {
    let trimmed: Vec<u8> = section
        .name
        .iter()
        .copied()
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8_lossy(&trimmed).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use goblin::pe::PE;

    const E_LFANEW: u32 = 0x40;

    fn write_u16(image: &mut [u8], offset: usize, value: u16) {
        image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(image: &mut [u8], offset: usize, value: u32) {
        image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// A synthetic mapped-image fixture the loader has to have mapped: DOS
    /// header, the headers the loader reads at map time, and two named
    /// section-table entries. `is_64` picks the magic width, so both PE
    /// widths ride through the fixture builder.
    fn synthetic_image(is_64: bool) -> Vec<u8> {
        let magic: u16 = if is_64 { 0x20B } else { 0x10B };
        let machine: u16 = if is_64 { 0x8664 } else { 0x14C };
        let size_of_optional: u16 = if is_64 { 240 } else { 224 };
        // The data-directory table starts the optional header's tail: PE32
        // holds 16 entries right after offset 96, PE32+ right after 112.
        let directories_offset = if is_64 { 112 } else { 96 };

        let optional = E_LFANEW as usize + 24;
        let image_length = optional + size_of_optional as usize + 80;
        let mut image = vec![0u8; image_length as usize];

        // DOS header: "MZ" and the address of the PE signature.
        image[0..2].copy_from_slice(b"MZ");
        write_u32(&mut image, 0x3C, E_LFANEW);

        // The PE signature and the COFF file header.
        write_u32(&mut image, E_LFANEW as usize, 0x0000_4550);
        write_u16(&mut image, E_LFANEW as usize + 4, machine);
        write_u16(&mut image, E_LFANEW as usize + 6, 2); // number_of_sections
        write_u16(
            &mut image,
            E_LFANEW as usize + 20,
            size_of_optional,
        );

        // The optional header: the magic width, an entry point (the loader
        // validates it), and the data-directory count.
        write_u16(&mut image, optional, magic);
        write_u32(&mut image, optional + 16, 0x1000); // address_of_entry_point
        write_u32(&mut image, optional + directories_offset - 4, 16);

        // The section table: .text and .rdata, plain names.
        let sections = optional + size_of_optional as usize;
        image[sections..sections + 5].copy_from_slice(b".text");
        image[sections + 40..sections + 46].copy_from_slice(b".rdata");
        image
    }

    fn field_map(is_64: bool) -> Vec<FieldMapDescriptor> {
        let image = synthetic_image(is_64);
        let pe = PE::parse(&image).expect("the synthetic fixture parses");
        image_field_map(&pe, PeFormat::from_pe(&pe))
    }

    fn named_rows(map: &[FieldMapDescriptor]) -> Vec<(&str, u64, u64)> {
        map.iter()
            .map(|row| (row.name.as_str(), row.offset, row.size))
            .collect()
    }

    #[test]
    fn the_pe32_field_map_names_every_header_the_loader_read() {
        // Issue #100 (roadmap R11a): the fixture's exact names, offsets and
        // sizes — offsets region-relative, sizes exact, for both widths.
        assert_eq!(
            named_rows(&field_map(false)),
            vec![
                ("DOS header", 0x0, 0x40),
                ("PE signature", 0x40, 4),
                ("COFF file header", 0x44, 20),
                ("Optional header", 0x58, 224),
                ("Data directories", 0x58 + 96, 16 * 8),
                (".text", 0x58 + 224, 40),
                (".rdata", 0x58 + 224 + 40, 40),
            ]
        );
    }

    #[test]
    fn the_pe64_field_map_names_every_header_the_loader_read() {
        // The optional header and data-directory table move with the magic
        // width; the DOS header and signature stay where they are.
        assert_eq!(
            named_rows(&field_map(true)),
            vec![
                ("DOS header", 0x0, 0x40),
                ("PE signature", 0x40, 4),
                ("COFF file header", 0x44, 20),
                ("Optional header", 0x58, 240),
                ("Data directories", 0x58 + 112, 16 * 8),
                (".text", 0x58 + 240, 40),
                (".rdata", 0x58 + 240 + 40, 40),
            ]
        );
    }

    #[test]
    fn each_section_table_entry_carries_its_sections_name() {
        // Issue #100 (roadmap R11a): one descriptor per section-table
        // entry, each spelling the section's own name.
        let map = field_map(true);
        let sections: Vec<&FieldMapDescriptor> = map
            .iter()
            .filter(|row| row.size == 40)
            .collect();
        assert_eq!(
            sections
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            vec![".text", ".rdata"],
            "one descriptor per section-table entry, naming the section"
        );
    }
}
