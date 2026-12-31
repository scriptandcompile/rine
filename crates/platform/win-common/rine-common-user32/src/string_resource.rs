//! String resource operations shared by 32-bit and 64-bit user32 wrappers.
//!
//! Both entries answer Windows' documented `LoadString` shape: the lookup is a
//! no-cache walk of the module's PE `.rsrc` every call, the copy never appends
//! a terminating null, a copy longer than the caller's capacity truncates to
//! that capacity, and the number of units copied is what the entry returns.
//! Failures — an unknown id, an empty string, a null buffer, a non-positive
//! capacity — answer `0` and leave the caller's buffer untouched.
//!
//! This module is the exception to "common crates are safe": the lookup walks
//! the guest's mapped image and copies through the caller's raw buffer, so
//! every `unsafe fn` in it states that contract in a `# Safety` section.

use rine_types::strings::{LPSTR, LPWSTR};

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x10B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x20B;

const RT_STRING: u32 = 6;
const RES_DIR_SIZE: usize = 16;
const RES_ENTRY_SIZE: usize = 8;

#[derive(Clone, Copy)]
enum ModuleLayout {
    MappedImage,
    FileImage,
}

#[derive(Clone, Copy)]
struct SectionHeader {
    virtual_address: u32,
    virtual_size: u32,
    raw_data_ptr: u32,
    raw_data_size: u32,
}

struct PeView<'a> {
    bytes: &'a [u8],
    layout: ModuleLayout,
    size_of_headers: u32,
    resource_rva: u32,
    sections: Vec<SectionHeader>,
}

/// LoadStringA - load an ANSI string resource into a caller-provided buffer.
///
/// The string is copied without a terminating null, truncates to
/// `cch_buffer_max` when it is longer, and the number of characters copied is
/// the return value. An unknown id, an empty string, a null `lp_buffer`, and a
/// non-positive `cch_buffer_max` answer `0` with the caller's buffer
/// untouched.
///
/// # Safety
/// `lp_buffer` must be null or point to at least `cch_buffer_max` writable bytes.
pub unsafe fn load_string_a(
    hinstance: usize,
    u_id: u32,
    lp_buffer: LPSTR,
    cch_buffer_max: i32,
) -> i32 {
    if lp_buffer.is_null() || cch_buffer_max <= 0 {
        return 0;
    }

    let buffer = lp_buffer.as_mut_ptr();
    let Some(utf16) = (unsafe { load_string_utf16(hinstance, u_id) }) else {
        return 0;
    };

    let ansi = utf16_to_cp1252(&utf16);
    if ansi.is_empty() {
        return 0;
    }

    let copy_len = ansi.len().min(cch_buffer_max as usize);
    unsafe {
        std::ptr::copy_nonoverlapping(ansi.as_ptr(), buffer, copy_len);
    }

    copy_len as i32
}

/// LoadStringW - load a UTF-16 string resource into a caller-provided buffer.
///
/// Same copy shape as [`load_string_a`] in UTF-16 units: no terminating null,
/// truncation to `cch_buffer_max`, and the number of units copied is the
/// return value. The W path rides the lookup's raw UTF-16 units and does not
/// touch the cp1252 table.
///
/// # Safety
/// `lp_buffer` must be null or point to at least `cch_buffer_max` writable
/// wide characters.
pub unsafe fn load_string_w(
    hinstance: usize,
    u_id: u32,
    lp_buffer: LPWSTR,
    cch_buffer_max: i32,
) -> i32 {
    if lp_buffer.is_null() || cch_buffer_max <= 0 {
        return 0;
    }

    let buffer = lp_buffer.as_mut_ptr();
    let Some(utf16) = (unsafe { load_string_utf16(hinstance, u_id) }) else {
        return 0;
    };

    if utf16.is_empty() {
        return 0;
    }

    let copy_len = utf16.len().min(cch_buffer_max as usize);
    unsafe {
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), buffer, copy_len);
    }

    copy_len as i32
}

/// The shared lookup under both entries: the UTF-16 units of the string
/// named `u_id` in the module `hinstance` names.
///
/// # Safety
/// `hinstance` is either `0` — which reads the main module's own file — or a
/// module handle naming an image mapped in this process, readable for its
/// whole `SizeOfImage` from its base.
unsafe fn load_string_utf16(hinstance: usize, u_id: u32) -> Option<Vec<u16>> {
    if hinstance == 0 {
        load_string_from_main_module_file(u_id)
    } else {
        unsafe { load_string_from_mapped_module(hinstance, u_id) }
    }
}

/// The string table of the PE image mapped at `module_base`.
///
/// # Safety
/// `module_base` names an image the loader mapped for its whole `SizeOfImage`,
/// readable from that base.
unsafe fn load_string_from_mapped_module(module_base: usize, u_id: u32) -> Option<Vec<u16>> {
    let mapped_len = mapped_image_len(module_base)?;
    let mapped = unsafe { std::slice::from_raw_parts(module_base as *const u8, mapped_len) };
    let pe = parse_pe_view(mapped, ModuleLayout::MappedImage)?;
    find_string_resource_utf16(&pe, u_id)
}

fn load_string_from_main_module_file(u_id: u32) -> Option<Vec<u16>> {
    let executable_path = guest_main_module_path()?;
    let bytes = std::fs::read(executable_path).ok()?;
    let pe = parse_pe_view(&bytes, ModuleLayout::FileImage)?;
    find_string_resource_utf16(&pe, u_id)
}

fn guest_main_module_path() -> Option<std::path::PathBuf> {
    // The guest's own argv row, not the host process's argv: the row
    // publishes the guest exe as its first entry whatever the launcher's
    // own flags (`--config`, run-record wiring) consume ahead of it
    // (issue #96's argv seam).
    rine_types::guest_argv::guest_argv()
        .first()
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

/// The mapped image's own span: the loader maps every image for its whole
/// `SizeOfImage`, so the PE header stamped at the base publishes the readable
/// length. This replaces the old `/proc/self/maps` span scan, which needed the
/// image's mappings to sit contiguous and readable.
///
/// # Safety
/// `module_base` must be readable for at least its first page, where the
/// header sits for every image a loader maps.
unsafe fn mapped_image_len(module_base: usize) -> Option<usize> {
    // A mapped image always starts with its headers, and a PE's header
    // table (DOS stub plus the NT headers it points at) lives inside the
    // first page, which is mapped for every real image.
    let headers = unsafe { std::slice::from_raw_parts(module_base as *const u8, 0x1000) };
    if read_u16(headers, 0)? != IMAGE_DOS_SIGNATURE {
        return None;
    }

    let pe_offset = read_u32(headers, 0x3C)? as usize;
    if read_u32(headers, pe_offset)? != IMAGE_NT_SIGNATURE {
        return None;
    }

    let optional = headers.get(pe_offset.checked_add(24)?..)?;
    // `SizeOfImage` sits at the same index in both optional header shapes'
    // standard fields: PE32+ drops `BaseOfData` but widens `ImageBase`, so
    // every field after the base lands at the same offset either way.
    match read_u16(optional, 0)? {
        IMAGE_NT_OPTIONAL_HDR32_MAGIC | IMAGE_NT_OPTIONAL_HDR64_MAGIC => {}
        _ => return None,
    }
    let size_of_image = read_u32(optional, 56)? as usize;

    // A sane image is at least a page and well below the host's address
    // space; anything outside that is a bad header, not a mapped image.
    (0x1000..0x1000_0000)
        .contains(&size_of_image)
        .then_some(size_of_image)
}

fn parse_pe_view(bytes: &[u8], layout: ModuleLayout) -> Option<PeView<'_>> {
    if read_u16(bytes, 0)? != IMAGE_DOS_SIGNATURE {
        return None;
    }

    let pe_offset = read_u32(bytes, 0x3C)? as usize;
    if read_u32(bytes, pe_offset)? != IMAGE_NT_SIGNATURE {
        return None;
    }

    let file_header_offset = pe_offset.checked_add(4)?;
    let number_of_sections = read_u16(bytes, file_header_offset + 2)? as usize;
    let optional_size = read_u16(bytes, file_header_offset + 16)? as usize;

    let optional_offset = file_header_offset.checked_add(20)?;
    let optional_end = optional_offset.checked_add(optional_size)?;
    if optional_end > bytes.len() || optional_size < 96 {
        return None;
    }

    let optional_magic = read_u16(bytes, optional_offset)?;
    let data_directory_offset = match optional_magic {
        IMAGE_NT_OPTIONAL_HDR32_MAGIC => optional_offset.checked_add(96)?,
        IMAGE_NT_OPTIONAL_HDR64_MAGIC => optional_offset.checked_add(112)?,
        _ => return None,
    };

    let size_of_headers = read_u32(bytes, optional_offset + 60)?;
    let resource_rva = read_u32(bytes, data_directory_offset + 8 * 2)?;

    let section_table_offset = optional_offset.checked_add(optional_size)?;
    let mut sections = Vec::with_capacity(number_of_sections);
    for idx in 0..number_of_sections {
        let base = section_table_offset.checked_add(idx.checked_mul(40)?)?;
        let virtual_size = read_u32(bytes, base + 8)?;
        let virtual_address = read_u32(bytes, base + 12)?;
        let raw_data_size = read_u32(bytes, base + 16)?;
        let raw_data_ptr = read_u32(bytes, base + 20)?;

        sections.push(SectionHeader {
            virtual_address,
            virtual_size,
            raw_data_ptr,
            raw_data_size,
        });
    }

    Some(PeView {
        bytes,
        layout,
        size_of_headers,
        resource_rva,
        sections,
    })
}

fn find_string_resource_utf16(pe: &PeView<'_>, u_id: u32) -> Option<Vec<u16>> {
    if pe.resource_rva == 0 {
        return None;
    }

    let resource_root = rva_to_offset(pe, pe.resource_rva)?;
    let type_dir_entries = resource_directory_entries(pe.bytes, resource_root)?;

    let mut type_dir_rel = None;
    for entry in type_dir_entries {
        let type_id = entry.name_or_id;
        if (type_id & 0x8000_0000) != 0 || type_id != RT_STRING || !entry.points_to_directory {
            continue;
        }
        type_dir_rel = Some(entry.target_offset);
        break;
    }

    let type_dir_rel = type_dir_rel?;
    let type_dir_abs = add_offsets(resource_root, type_dir_rel as usize)?;
    let name_entries = resource_directory_entries(pe.bytes, type_dir_abs)?;

    let block_id = (u_id >> 4).checked_add(1)?;
    let mut lang_dir_rel = None;
    let mut leaf_data_rel = None;
    for entry in name_entries {
        if (entry.name_or_id & 0x8000_0000) != 0 || entry.name_or_id != block_id {
            continue;
        }

        if entry.points_to_directory {
            lang_dir_rel = Some(entry.target_offset);
        } else {
            leaf_data_rel = Some(entry.target_offset);
        }
        break;
    }

    let data_entry_rel = if let Some(leaf) = leaf_data_rel {
        leaf
    } else {
        let lang_dir_rel = lang_dir_rel?;
        let lang_dir_abs = add_offsets(resource_root, lang_dir_rel as usize)?;
        let lang_entries = resource_directory_entries(pe.bytes, lang_dir_abs)?;
        let mut candidates = Vec::new();

        for entry in lang_entries {
            if (entry.name_or_id & 0x8000_0000) != 0 || entry.points_to_directory {
                continue;
            }
            candidates.push((entry.name_or_id, entry.target_offset));
        }

        choose_lowest_lang_data_entry(&candidates)?
    };

    let data_entry_abs = add_offsets(resource_root, data_entry_rel as usize)?;
    let data_rva = read_u32(pe.bytes, data_entry_abs)?;
    let data_size = read_u32(pe.bytes, data_entry_abs + 4)? as usize;
    let data_offset = rva_to_offset(pe, data_rva)?;
    let data_end = data_offset.checked_add(data_size)?;
    let data = pe.bytes.get(data_offset..data_end)?;

    let slot = (u_id & 0xF) as usize;
    extract_string_slot_utf16(data, slot)
}

fn resource_directory_entries(bytes: &[u8], dir_abs: usize) -> Option<Vec<ResourceEntry>> {
    let named_count = read_u16(bytes, dir_abs + 12)? as usize;
    let id_count = read_u16(bytes, dir_abs + 14)? as usize;
    let total = named_count.checked_add(id_count)?;

    let mut entries = Vec::with_capacity(total);
    let entries_start = dir_abs.checked_add(RES_DIR_SIZE)?;
    for idx in 0..total {
        let base = entries_start.checked_add(idx.checked_mul(RES_ENTRY_SIZE)?)?;
        let name_or_id = read_u32(bytes, base)?;
        let data_or_dir = read_u32(bytes, base + 4)?;

        entries.push(ResourceEntry {
            name_or_id,
            points_to_directory: (data_or_dir & 0x8000_0000) != 0,
            target_offset: data_or_dir & 0x7FFF_FFFF,
        });
    }

    Some(entries)
}

struct ResourceEntry {
    name_or_id: u32,
    points_to_directory: bool,
    target_offset: u32,
}

fn choose_lowest_lang_data_entry(candidates: &[(u32, u32)]) -> Option<u32> {
    candidates
        .iter()
        .min_by_key(|(lang, _)| *lang)
        .map(|(_, offset)| *offset)
}

fn extract_string_slot_utf16(block_data: &[u8], slot: usize) -> Option<Vec<u16>> {
    if slot >= 16 {
        return None;
    }

    let mut cursor = 0usize;
    for idx in 0..16 {
        let len = read_u16(block_data, cursor)? as usize;
        cursor = cursor.checked_add(2)?;
        let byte_len = len.checked_mul(2)?;
        let raw = block_data.get(cursor..cursor.checked_add(byte_len)?)?;

        if idx == slot {
            let mut out = Vec::with_capacity(len);
            for pair in raw.as_chunks::<2>().0 {
                out.push(u16::from_le_bytes([pair[0], pair[1]]));
            }
            return Some(out);
        }

        cursor = cursor.checked_add(byte_len)?;
    }

    None
}

/// Convert UTF-16 units to cp1252 bytes: ASCII stays identity, Latin-1
/// (`0xA0..=0xFF`) stays identity, and the cp1252 punctuation the Windows
/// 95-era string tables carry (smart quotes, en dashes, and friends) maps
/// through the table below. Only genuinely unmappable code points — and
/// unpaired UTF-16 surrogates — land on `?`.
fn utf16_to_cp1252(input: &[u16]) -> Vec<u8> {
    std::char::decode_utf16(input.iter().copied())
        .map(|decoded| match decoded {
            Ok(ch) => encode_cp1252(ch),
            Err(_) => b'?',
        })
        .collect()
}

fn encode_cp1252(ch: char) -> u8 {
    if (ch as u32) <= 0x7F || (0xA0..=0xFF).contains(&(ch as u32)) {
        return ch as u8;
    }

    match ch {
        '\u{20AC}' => 0x80,
        '\u{201A}' => 0x82,
        '\u{0192}' => 0x83,
        '\u{201E}' => 0x84,
        '\u{2026}' => 0x85,
        '\u{2020}' => 0x86,
        '\u{2021}' => 0x87,
        '\u{02C6}' => 0x88,
        '\u{2030}' => 0x89,
        '\u{0160}' => 0x8A,
        '\u{2039}' => 0x8B,
        '\u{0152}' => 0x8C,
        '\u{017D}' => 0x8E,
        '\u{2018}' => 0x91,
        '\u{2019}' => 0x92,
        '\u{201C}' => 0x93,
        '\u{201D}' => 0x94,
        '\u{2022}' => 0x95,
        '\u{2013}' => 0x96,
        '\u{2014}' => 0x97,
        '\u{02DC}' => 0x98,
        '\u{2122}' => 0x99,
        '\u{0161}' => 0x9A,
        '\u{203A}' => 0x9B,
        '\u{0153}' => 0x9C,
        '\u{017E}' => 0x9E,
        '\u{0178}' => 0x9F,
        _ => b'?',
    }
}

fn rva_to_offset(pe: &PeView<'_>, rva: u32) -> Option<usize> {
    match pe.layout {
        ModuleLayout::MappedImage => {
            let offset = rva as usize;
            (offset < pe.bytes.len()).then_some(offset)
        }
        ModuleLayout::FileImage => {
            for section in &pe.sections {
                let section_start = section.virtual_address;
                let section_span = section.virtual_size.max(section.raw_data_size);
                let section_end = section_start.checked_add(section_span)?;

                if rva < section_start || rva >= section_end {
                    continue;
                }

                let within_section = rva.checked_sub(section_start)?;
                if within_section >= section.raw_data_size {
                    return None;
                }

                let raw = section.raw_data_ptr.checked_add(within_section)? as usize;
                return (raw < pe.bytes.len()).then_some(raw);
            }

            if rva < pe.size_of_headers {
                let header_offset = rva as usize;
                return (header_offset < pe.bytes.len()).then_some(header_offset);
            }

            None
        }
    }
}

fn add_offsets(base: usize, rel: usize) -> Option<usize> {
    base.checked_add(rel)
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let raw = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let raw = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PE image the loader would hand over a mapped base, its `.rsrc`
    /// holding one RT_STRING tree. Resource RVA == file offset (identity) and
    /// == the offset the mapped base reads, so both [`ModuleLayout`]s walk
    /// the same tree.
    fn build_string_table_image(blocks: &[(u32, Vec<(Option<u32>, Vec<u8>)>)]) -> Vec<u8> {
        const RSRC: usize = 0x1000;
        const IMAGE_LEN: usize = RSRC + 0x1000;

        let mut image = vec![0u8; IMAGE_LEN];

        let put = |image: &mut [u8], off: usize, value: u32| {
            image[off..off + 4].copy_from_slice(&value.to_le_bytes())
        };
        let put16 = |image: &mut [u8], off: usize, value: u16| {
            image[off..off + 2].copy_from_slice(&value.to_le_bytes())
        };

        image[0..2].copy_from_slice(b"MZ");
        put(&mut image, 0x3C, 0x100);
        put(&mut image, 0x100, IMAGE_NT_SIGNATURE);
        let file_header = 0x104;
        put16(&mut image, file_header + 2, 1);
        put16(&mut image, file_header + 16, 224);
        let optional = file_header + 20;
        put16(&mut image, optional, IMAGE_NT_OPTIONAL_HDR32_MAGIC);
        put(&mut image, optional + 56, IMAGE_LEN as u32); // SizeOfImage
        put(&mut image, optional + 60, 0x200); // SizeOfHeaders
        // Data directory entry 2 (the resource directory): its RVA, then size.
        put(&mut image, optional + 96 + 2 * 8, RSRC as u32);
        // The one section: identity VA/raw offsets covering the resource tree.
        let section = optional + 224;
        put(&mut image, section + 8, 0x1000); // VirtualSize
        put(&mut image, section + 12, RSRC as u32); // VirtualAddress
        put(&mut image, section + 16, 0x1000); // SizeOfRawData
        put(&mut image, section + 20, RSRC as u32); // PointerToRawData

        // The resource tree: a root with one RT_STRING entry, a type
        // directory with one entry per block, lang directories where a block
        // carries them, then one data entry (RVA, size) per block child, and
        // last the string-block payloads.
        let root = RSRC;
        put16(&mut image, root + 14, 1); // one id entry in the root directory
        put(&mut image, root + 16, RT_STRING); // the root entry starts at +16,
        put(&mut image, root + 20, 0x8000_0000 | 24); // pointing at the type dir

        let type_dir = root + 16 + 8;
        put16(&mut image, type_dir + 14, blocks.len() as u16);

        let mut cursor = type_dir + 16 + 8 * blocks.len();
        struct BlockPlacement {
            lang_dir: Option<usize>,
            data_entries: Vec<usize>,
            payloads: Vec<usize>,
        }
        let mut placements = Vec::new();
        for (_, children) in blocks {
            let lang_dir = if children.len() > 1 || children.iter().any(|(lang, _)| lang.is_some())
            {
                let off = cursor;
                cursor += 16 + 8 * children.len();
                Some(off)
            } else {
                None
            };
            let mut data_entries = Vec::new();
            for _ in children {
                data_entries.push(cursor);
                cursor += 8;
            }
            let mut payloads = Vec::new();
            for (_, payload) in children {
                payloads.push(cursor);
                cursor += payload.len().div_ceil(2) * 2;
            }
            placements.push(BlockPlacement {
                lang_dir,
                data_entries,
                payloads,
            });
        }

        for (idx, (name, children)) in blocks.iter().enumerate() {
            let entry = type_dir + 16 + idx * 8;
            put(&mut image, entry, *name);
            match placements[idx].lang_dir {
                Some(dir) => {
                    put(&mut image, entry + 4, 0x8000_0000 | (dir - RSRC) as u32);
                    put16(&mut image, dir + 14, children.len() as u16);
                    for child in 0..children.len() {
                        let lang_slot = dir + 16 + child * 8;
                        put(&mut image, lang_slot, children[child].0.unwrap());
                        put(
                            &mut image,
                            lang_slot + 4,
                            (placements[idx].data_entries[child] - RSRC) as u32,
                        );
                    }
                }
                None => {
                    put(
                        &mut image,
                        entry + 4,
                        (placements[idx].data_entries[0] - RSRC) as u32,
                    );
                }
            }
        }

        for (block_idx, (_, children)) in blocks.iter().enumerate() {
            for (child, (_, payload)) in children.iter().enumerate() {
                let data_entry = placements[block_idx].data_entries[child];
                let payload_off = placements[block_idx].payloads[child];
                put(&mut image, data_entry, payload_off as u32);
                put(&mut image, data_entry + 4, payload.len() as u32);
                image[payload_off..payload_off + payload.len()].copy_from_slice(payload);
            }
        }

        image
    }

    fn string_block(entries: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in entries {
            out.extend_from_slice(&(entry.encode_utf16().count() as u16).to_le_bytes());
            for unit in entry.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        out
    }

    /// Slot ids: 1 plain, 3 empty, 6 cp1252, 7 long, 15/16 the block edge,
    /// 0x20 carries the two language variants; 4242 stays unknown.
    fn sample_image() -> Vec<u8> {
        let block_one = string_block(&[
            "",
            "First string",
            "",
            "",
            "",
            "",
            "\u{2018}\u{2019}\u{201C}\u{201D}\u{2013}\u{2014}é",
            "Does not fit in a tiny buffer",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "id fifteen",
        ]);
        let block_two = string_block(&["id sixteen"]);
        let lang_english = string_block(&["english variant"]);
        let lang_german = string_block(&["german variant"]);

        build_string_table_image(&[
            (1, vec![(None, block_one)]),
            (2, vec![(None, block_two)]),
            (
                3,
                vec![(Some(0x0409), lang_english), (Some(0x0407), lang_german)],
            ),
        ])
    }

    #[test]
    fn load_string_a_copies_without_terminator_and_truncates_to_capacity() {
        let image = sample_image();
        let hinstance = image.as_ptr() as usize;

        let mut buffer = [b'S'; 64];
        let copied =
            unsafe { load_string_a(hinstance, 1, LPSTR::from_raw(buffer.as_mut_ptr()), 64) };
        assert_eq!(copied, 12);
        assert_eq!(&buffer[..12], *b"First string");
        assert_eq!(buffer[12], b'S'); // no terminating null, tail untouched

        let mut buffer = [b'S'; 64];
        let copied =
            unsafe { load_string_a(hinstance, 1, LPSTR::from_raw(buffer.as_mut_ptr()), 5) };
        assert_eq!(copied, 5);
        assert_eq!(&buffer[..5], *b"First");
        assert_eq!(buffer[5], b'S');

        let mut buffer = [b'S'; 64];
        let copied =
            unsafe { load_string_a(hinstance, 6, LPSTR::from_raw(buffer.as_mut_ptr()), 64) };
        assert_eq!(copied, 7);
        assert_eq!(&buffer[..7], [0x91, 0x92, 0x93, 0x94, 0x96, 0x97, 0xE9]);

        // The block-edge ids resolve through their own blocks, and the two
        // language variants of id 0x20 answer the lowest LANGID.
        let mut buffer = [b'S'; 64];
        assert_eq!(
            unsafe { load_string_a(hinstance, 15, LPSTR::from_raw(buffer.as_mut_ptr()), 64) },
            10
        );
        assert_eq!(&buffer[..10], *b"id fifteen");
        let mut buffer = [b'S'; 64];
        assert_eq!(
            unsafe { load_string_a(hinstance, 16, LPSTR::from_raw(buffer.as_mut_ptr()), 64) },
            10
        );
        assert_eq!(&buffer[..10], *b"id sixteen");
        let mut buffer = [b'S'; 64];
        assert_eq!(
            unsafe { load_string_a(hinstance, 0x20, LPSTR::from_raw(buffer.as_mut_ptr()), 64) },
            14
        );
        assert_eq!(&buffer[..14], *b"german variant");
    }

    #[test]
    fn load_string_w_copies_utf16_units_without_terminator() {
        let image = sample_image();
        let hinstance = image.as_ptr() as usize;

        let mut buffer = [0x0053u16; 64];
        let copied =
            unsafe { load_string_w(hinstance, 1, LPWSTR::from_raw(buffer.as_mut_ptr()), 64) };
        assert_eq!(copied, 12);
        assert_eq!(
            &buffer[..12],
            "First string".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(buffer[12], 0x0053);

        let mut buffer = [0x0053u16; 64];
        let copied =
            unsafe { load_string_w(hinstance, 6, LPWSTR::from_raw(buffer.as_mut_ptr()), 3) };
        assert_eq!(copied, 3);
        assert_eq!(buffer[..3], [0x2018, 0x2019, 0x201C]);
        assert_eq!(buffer[3], 0x0053);

        // The W path answers the raw UTF-16 units, not the cp1252 table.
        let mut buffer = [0x0053u16; 64];
        let copied =
            unsafe { load_string_w(hinstance, 6, LPWSTR::from_raw(buffer.as_mut_ptr()), 64) };
        assert_eq!(copied, 7);
        assert_eq!(
            buffer[..7],
            [0x2018, 0x2019, 0x201C, 0x201D, 0x2013, 0x2014, 0x00E9]
        );
    }

    #[test]
    fn load_string_entries_answer_zero_without_touching_the_buffer() {
        let image = sample_image();
        let hinstance = image.as_ptr() as usize;

        for u_id in [3, 4242] {
            let mut buffer = [b'X'; 16];
            assert_eq!(
                unsafe { load_string_a(hinstance, u_id, LPSTR::from_raw(buffer.as_mut_ptr()), 16) },
                0,
                "empty slot {u_id} answers zero"
            );
            assert_eq!(buffer, *b"XXXXXXXXXXXXXXXX");

            let mut buffer = [0x0053u16; 16];
            assert_eq!(
                unsafe {
                    load_string_w(hinstance, u_id, LPWSTR::from_raw(buffer.as_mut_ptr()), 16)
                },
                0
            );
            assert!(buffer.iter().all(|unit| *unit == 0x0053));
        }

        // Non-positive capacities answer 0 without writing.
        let mut buffer = [b'X'; 16];
        assert_eq!(
            unsafe { load_string_a(hinstance, 1, LPSTR::from_raw(buffer.as_mut_ptr()), 0) },
            0
        );
        assert_eq!(
            unsafe { load_string_a(hinstance, 1, LPSTR::from_raw(buffer.as_mut_ptr()), -1) },
            0
        );
        assert_eq!(buffer, *b"XXXXXXXXXXXXXXXX");

        // Null buffers answer 0.
        assert_eq!(unsafe { load_string_a(hinstance, 1, LPSTR::NULL, 16) }, 0);
        assert_eq!(unsafe { load_string_w(hinstance, 1, LPWSTR::NULL, 16) }, 0);
    }

    #[test]
    fn load_string_a_answers_zero_and_leaves_buffer_untouched_when_main_module_file_is_not_pe() {
        // The hinstance == 0 hand: the main module's own file. In a host
        // unit test that file is this test binary (not a PE), so the lookup
        // fails and the buffer stays as the caller left it.
        let mut buffer = [b'X', b'Y', 0, b'Z'];
        let written = unsafe { load_string_a(0, 1, LPSTR::from_raw(buffer.as_mut_ptr()), 4) };
        assert_eq!(written, 0);
        assert_eq!(buffer, *b"XY\0Z");
    }

    #[test]
    fn find_string_resource_utf16_answers_none_for_unknown_blocks() {
        let image = sample_image();
        let pe = parse_pe_view(&image, ModuleLayout::FileImage).unwrap();
        assert!(find_string_resource_utf16(&pe, 4242).is_none());
        assert_eq!(
            find_string_resource_utf16(&pe, 0x20).unwrap(),
            "german variant".encode_utf16().collect::<Vec<_>>()
        );
    }

    #[test]
    fn extract_string_slot_utf16_resyncs_the_length_walk() {
        let mut data = Vec::new();
        // slot 0 empty, slot 1 "AB", slot 2 empty, slot 3 "C", slots 4-5
        // skipped, slot 6 "D": every slot's offset resyncs off lengths.
        for entry in ["", "AB", "", "C", "", "", "D"] {
            data.extend_from_slice(&(entry.encode_utf16().count() as u16).to_le_bytes());
            for unit in entry.encode_utf16() {
                data.extend_from_slice(&unit.to_le_bytes());
            }
        }

        let slot_one = extract_string_slot_utf16(&data, 1).unwrap();
        assert_eq!(slot_one, "AB".encode_utf16().collect::<Vec<_>>());
        let slot_three = extract_string_slot_utf16(&data, 3).unwrap();
        assert_eq!(slot_three, "C".encode_utf16().collect::<Vec<_>>());
        let slot_six = extract_string_slot_utf16(&data, 6).unwrap();
        assert_eq!(slot_six, "D".encode_utf16().collect::<Vec<_>>());
        let slot_empty = extract_string_slot_utf16(&data, 0).unwrap();
        assert!(slot_empty.is_empty());
    }

    #[test]
    fn choose_lowest_lang_data_entry_picks_lowest_langid() {
        let selected = choose_lowest_lang_data_entry(&[(0x0409, 11), (0x0000, 22), (0x0411, 33)]);
        assert_eq!(selected, Some(22));
    }

    #[test]
    fn utf16_to_cp1252_maps_high_range_characters_and_falls_back_to_question_mark() {
        let input: Vec<u16> = "Hi€‘„A-é".encode_utf16().chain([0x03BB]).collect();
        let out = utf16_to_cp1252(&input);
        assert_eq!(out, [b'H', b'i', 0x80, 0x91, 0x84, b'A', b'-', 0xE9, b'?']);
    }

    #[test]
    fn utf16_to_cp1252_falls_back_on_unpaired_surrogates_and_unmappable() {
        let input: Vec<u16> = vec![b'A' as u16, 0xD83D, 0x0080, b'Z' as u16];
        let out = utf16_to_cp1252(&input);
        assert_eq!(out, [b'A', b'?', b'?', b'Z']);
    }

    #[test]
    fn utf16_to_cp1252_covers_all_defined_high_range_bytes() {
        // Every cp1252-defined high byte 0x80..=0x9F (skipping the five
        // undefined slots) round-trips from its Unicode code point.
        let defined: Vec<u16> = [
            0x20AC, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
            0x0152, 0x017D, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122,
            0x0161, 0x203A, 0x0153, 0x017E, 0x0178,
        ]
        .to_vec();
        let out = utf16_to_cp1252(&defined);
        assert_eq!(
            out,
            [
                0x80, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8E, 0x91,
                0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0x9B, 0x9C, 0x9E, 0x9F,
            ]
        );
    }
}
