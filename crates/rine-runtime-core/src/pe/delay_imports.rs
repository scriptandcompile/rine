//! Parse a PE image's delay-import directory (data directory 13).
//!
//! goblin exposes the directory's location but not its contents, and the
//! GNU toolchain emits no delay directory at all. rine parses the descriptor
//! table itself so the loader can bind delay imports when it maps the image
//! (issue #22): the guest's first call into a delay-load export reaches an
//! answer already in the IAT slot, so no delay-helper stub ever runs.

use goblin::pe::PE;
use thiserror::Error;

use super::parser::PeFormat;

/// A delay-import descriptor is seven little-endian DWORDs wide.
pub const DELAY_IMPORT_DESCRIPTOR_SIZE: usize = 28;

/// The bit of a descriptor's attributes field the loader reads as the
/// RvaBased flag: set, the attributes field holds flags and the DLL name
/// lands in the descriptor's fifth field (the encoding MSVC emits from
/// 2012 on); clear, the attributes field is itself the DLL name's RVA.
const RVA_BASED: u32 = 0x4;

/// Descriptor fields, by position. The classic encoding puts the DLL name
/// in the first field, and the import lookup table and function-pointer
/// table follow it. The RvaBased variant moves the DLL name to the fifth
/// field; rine reads the table fields the classic way does. No GNU toolchain
/// emits a delay directory, so the fixture's patcher writes the table the
/// parser reads, and an MSVC-built binary's directory is future work.
const ATTRIBUTES: usize = 0;
const LOOKUP_TABLE_RVA: usize = 1;
const IMPORT_ADDRESS_TABLE_RVA: usize = 2;
const RVA_BASED_NAME_RVA: usize = 4;

/// The bit of a lookup-table entry that keys an ordinal number.
const ORDINAL_FLAG: u32 = 0x8000_0000;

/// The bit of a lookup-table entry that says no name follows the hint.
const NAME_DEFINED: u32 = 0x4000_0000;

/// One delay-import thunk, as its lookup-table entry names it.
#[derive(Debug, PartialEq, Eq)]
pub enum DelayThunk {
    Name(String),
    Ordinal(u16),
}

/// One delay-import descriptor: the DLL named, the thunks its lookup table
/// carries, and the RVA of the function-pointer slots the loader fills —
/// one slot per thunk, each `PeFormat`'s pointer width wide.
#[derive(Debug, PartialEq, Eq)]
pub struct DelayImportDll {
    pub dll_name: String,
    pub thunks: Vec<DelayThunk>,
    pub iat_rva: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DelayImportError {
    /// The directory ends without a terminator, a table read lands outside
    /// the image, or the delay import address table has no slots.
    #[error("malformed delay-import table")]
    MalformedTable,
    /// A descriptor or thunk names nothing: no DLL string inside the image.
    #[error("delay import names nothing")]
    MissingName,
}

/// The delay-import directory of a parsed PE, with the directory entry's
/// location and size taken from the optional header. An image without a
/// delay directory resolves nothing.
pub fn delay_imports(
    image: &[u8],
    pe: &PE,
    pe_format: PeFormat,
) -> Result<Vec<DelayImportDll>, DelayImportError> {
    let directory = pe
        .header
        .optional_header
        .as_ref()
        .and_then(|optional| optional.data_directories.get_delay_import_descriptor())
        .copied()
        .filter(|directory| directory.virtual_address != 0);
    let Some(directory) = directory else {
        return Ok(Vec::new());
    };
    delay_imports_at(image, directory.virtual_address, directory.size, pe_format)
}

/// Walk the descriptor table the data directory names. The table ends with
/// a zero descriptor; without one, the walk runs until the directory's
/// stated size. The IAT slots are as wide as the image's pointers, so
/// `pe_format` is needed to bound them.
pub fn delay_imports_at(
    image: &[u8],
    directory_rva: u32,
    directory_size: u32,
    pe_format: PeFormat,
) -> Result<Vec<DelayImportDll>, DelayImportError> {
    let slot_size: u64 = match pe_format {
        PeFormat::Pe32Plus => 8,
        PeFormat::Pe32 => 4,
    };
    let directory_end = u64::from(directory_rva) + u64::from(directory_size);
    let mut dlls = Vec::new();
    let mut at = u64::from(directory_rva);

    loop {
        if at + DELAY_IMPORT_DESCRIPTOR_SIZE as u64 > directory_end {
            // A table that ran to the end of its directory never saw the
            // zero descriptor it ends on.
            return Err(DelayImportError::MalformedTable);
        }
        let fields = read_descriptor(image, at)?;
        if fields.iter().all(|field| *field == 0) {
            return Ok(dlls);
        }

        let name_rva = if fields[ATTRIBUTES] & RVA_BASED != 0 {
            fields[RVA_BASED_NAME_RVA]
        } else {
            fields[ATTRIBUTES]
        };
        let dll_name = read_ascii(image, name_rva).ok_or(DelayImportError::MissingName)?;

        let mut thunks = Vec::new();
        let mut thunk_at = u64::from(fields[LOOKUP_TABLE_RVA]);
        loop {
            let entry = read_u32(image, thunk_at).ok_or(DelayImportError::MalformedTable)?;
            if entry == 0 {
                break;
            }
            if entry & ORDINAL_FLAG != 0 {
                thunks.push(DelayThunk::Ordinal((entry & 0xFFFF) as u16));
            } else {
                // A name entry names the hint/name record that follows: the
                // hint is two bytes wide, so the name follows it two bytes
                // later, its flag bits masked off the RVA.
                let hint_name = entry & !(NAME_DEFINED | ORDINAL_FLAG);
                let name = read_ascii(image, hint_name + 2).ok_or(DelayImportError::MissingName)?;
                thunks.push(DelayThunk::Name(name));
            }
            thunk_at += 4;
        }

        if fields[IMPORT_ADDRESS_TABLE_RVA] == 0 {
            return Err(DelayImportError::MalformedTable);
        }
        if u64::from(fields[IMPORT_ADDRESS_TABLE_RVA]) + thunks.len() as u64 * slot_size
            > image.len() as u64
        {
            return Err(DelayImportError::MalformedTable);
        }

        dlls.push(DelayImportDll {
            dll_name,
            thunks,
            iat_rva: fields[IMPORT_ADDRESS_TABLE_RVA],
        });
        at += DELAY_IMPORT_DESCRIPTOR_SIZE as u64;
    }
}

/// The seven fields of the descriptor at `at`, or an error when its range
/// lands outside the image.
fn read_descriptor(image: &[u8], at: u64) -> Result<[u32; 7], DelayImportError> {
    let mut fields = [0u32; 7];
    for (index, field) in fields.iter_mut().enumerate() {
        *field =
            read_u32(image, at + (index as u64) * 4).ok_or(DelayImportError::MalformedTable)?;
    }
    Ok(fields)
}

fn read_u32(image: &[u8], at: u64) -> Option<u32> {
    let start = usize::try_from(at).ok()?;
    let bytes = image.get(start..start.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// The NUL-terminated ASCII string at `rva`, bounded by the image: no
/// terminator within the image reads as no name.
fn read_ascii(image: &[u8], rva: u32) -> Option<String> {
    let start = usize::try_from(rva).ok()?;
    let bytes = image.get(start..)?;
    let end = bytes.iter().position(|byte| *byte == 0)?;
    let name = &bytes[..end];
    if name.is_empty() || !name.is_ascii() {
        return None;
    }
    Some(String::from_utf8_lossy(name).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The delay table lands at RVA 0x1000, past the headers.
    const TABLE_RVA: u32 = 0x1000;

    /// A classic v1 descriptor: the fields name the DLL string, the ILT,
    /// and the IAT; the rest stay zero.
    fn descriptor(name_rva: u32, ilt_rva: u32, iat_rva: u32) -> Vec<u8> {
        [name_rva, ilt_rva, iat_rva, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    #[test]
    fn parses_classic_encoding_and_terminator() {
        // The table: one descriptor, its zero terminator right behind it,
        // then the ILT (a name thunk, then the null), one 8-byte IAT slot,
        // the DLL string, and the hint/name record.
        let mut table = descriptor(
            TABLE_RVA + 80, // DLL name
            TABLE_RVA + 56, // ILT
            TABLE_RVA + 64, // IAT: one 8-byte slot
        );
        table.extend([0u8; 28]); // terminator
        table.extend(
            [TABLE_RVA + 96u32, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        table.extend([0u8; 8]); // the slot fills in at load time
        table.resize(80, 0);
        table.extend(b"delay.dll\0"); // name at 80
        table.resize(96, 0);
        table.extend([0u8; 2]); // the hint, whose value rine ignores
        table.extend(b"Answer\0");
        let image = padded_table(&table);
        let dlls = delay_imports_at(&image, TABLE_RVA, table.len() as u32, PeFormat::Pe32Plus)
            .expect("classic delay directory");
        assert_eq!(dlls.len(), 1);
        assert_eq!(dlls[0].dll_name, "delay.dll");
        assert_eq!(dlls[0].iat_rva, TABLE_RVA + 64);
        assert_eq!(dlls[0].thunks, vec![DelayThunk::Name("Answer".into())]);
    }

    #[test]
    fn parses_rva_based_descriptor_and_ordinal_thunks() {
        // MSVC 2012+: the attributes field carries the RvaBased flag, and
        // the DLL name lands in the fifth field. The ILT carries an ordinal.
        let fields: [u32; 7] = [
            RVA_BASED,
            TABLE_RVA + 56, // ILT
            TABLE_RVA + 64, // IAT: one 4-byte slot for PE32
            0,              // hmod
            TABLE_RVA + 72, // DLL name
            0,
            0,
        ];
        let mut table: Vec<u8> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
        table.extend([0u8; 28]); // terminator
        table.extend(
            [ORDINAL_FLAG | 61u32, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        table.extend([0u8; 4]); // the slot fills in at load time
        table.resize(72, 0);
        table.extend(b"kernel32.dll\0");
        let image = padded_table(&table);
        let dlls = delay_imports_at(&image, TABLE_RVA, table.len() as u32, PeFormat::Pe32)
            .expect("rva-based delay directory");
        assert_eq!(dlls.len(), 1);
        assert_eq!(dlls[0].dll_name, "kernel32.dll");
        assert_eq!(dlls[0].thunks, vec![DelayThunk::Ordinal(61)]);
    }

    #[test]
    fn rejects_tables_without_terminator_or_names() {
        // A lone descriptor running to the end of the directory: the walk
        // advances to the next descriptor and finds the directory ends.
        // (The name's RVA keeps the RvaBased bit clear: offset 40.)
        let mut table = descriptor(TABLE_RVA + 40, TABLE_RVA + 28, TABLE_RVA + 28);
        table.extend([0u8; 12]); // null-terminated lookup table, padded
        table.extend(b"dll\0"); // the DLL name at 40
        let image = padded_table(&table);
        assert_eq!(
            delay_imports_at(&image, TABLE_RVA, table.len() as u32, PeFormat::Pe32Plus),
            Err(DelayImportError::MalformedTable)
        );

        // A name RVA pointing outside the image.
        let table = descriptor(TABLE_RVA + 0x1_0000, TABLE_RVA + 28, TABLE_RVA + 28);
        let image = padded_table(&table);
        assert_eq!(
            delay_imports_at(&image, TABLE_RVA, table.len() as u32, PeFormat::Pe32Plus),
            Err(DelayImportError::MissingName)
        );
    }

    /// The table lives at `TABLE_RVA`, so headers fill the low page.
    fn padded_table(table: &[u8]) -> Vec<u8> {
        let mut image = vec![0u8; TABLE_RVA as usize];
        image.extend_from_slice(table);
        image
    }
}
