use std::ptr;
use std::ptr::NonNull;

use goblin::pe::PE;
use goblin::pe::relocation;
use goblin::pe::section_table;
use nix::sys::mman;
use rine_types::memory::{BaseAddress, FileOffset, RelativeVirtualAddress, VirtualAddress};
use thiserror::Error;
use tracing::{debug, warn};

use crate::pe::parser::{ParsedPe, PeFormat};

#[derive(Debug, Error)]
pub enum LoaderError {
    #[error("mmap failed: {0}")]
    Mmap(#[from] nix::Error),

    #[error("image size is zero")]
    ZeroImageSize,

    #[error("unsupported base relocation type {0} at RVA {1:#x}")]
    UnsupportedRelocation(u8, u64),

    #[error("relocation error: {0}")]
    RelocationParse(String),

    #[error(
        "section {name} raw data range [{offset:#x}..{end:#x}] exceeds file size {file_len:#x}"
    )]
    SectionOutOfBounds {
        name: String,
        offset: u32,
        end: u32,
        file_len: usize,
    },
}

/// A PE image loaded into memory with sections mapped at the correct virtual addresses.
pub struct LoadedImage {
    /// Base address where the image is mapped.
    base: BaseAddress,
    /// Total size of the mapped region.
    size: usize,
    /// The delta between the actual load address and the PE's preferred image base.
    /// Used for applying relocations.
    relocation_delta: i64,
    /// False when this handle names a mapping somebody else owns: a reader
    /// through such a handle never unmaps the image it reads.
    mapping_owned: bool,
}

// SAFETY: The mapped memory is owned exclusively by this struct.
unsafe impl Send for LoadedImage {}
unsafe impl Sync for LoadedImage {}

impl LoadedImage {
    /// Returns the base address of the loaded image.
    pub fn base(&self) -> BaseAddress {
        self.base
    }

    /// Returns the total mapped size of the image.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Returns the delta between where the image mapped and where it asked to
    /// load, the value the loader applied base relocations with.
    pub fn relocation_delta(&self) -> i64 {
        self.relocation_delta
    }

    /// Returns the address of the entry point.
    pub fn entry_point(&self, entry_rva: RelativeVirtualAddress) -> VirtualAddress {
        self.base.offset(entry_rva)
    }

    /// Returns the address of a given RVA within the loaded image.
    #[allow(dead_code)]
    pub fn rva_to_va(&self, rva: RelativeVirtualAddress) -> VirtualAddress {
        self.base.offset(rva)
    }

    /// The mapped image's bytes: tables the loader reads (the delay-import
    /// directory, export tables) are read from the mapping, not the file.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `base` and `size` name this image's private mapping, which
        // stays mapped and initialized for the image's lifetime. Nobody hands
        // out mutable references to its bytes: the resolver patches IAT
        // slots through `write_iat_entry`, never a slice.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr(), self.size) }
    }

    /// Load a parsed PE into memory: allocate virtual address space, copy sections,
    /// and apply relocations. Memory remains writable so that import resolution
    /// can patch the IAT before protections are finalized.
    ///
    /// Call [`LoadedImage::protect`] after import resolution to set each section's
    /// final memory permissions.
    pub fn load(parsed: &ParsedPe) -> Result<Self, LoaderError> {
        let pe = &parsed.pe;

        let image_size = pe
            .header
            .optional_header
            .map(|oh| oh.windows_fields.size_of_image as usize)
            .unwrap_or(0);

        if image_size == 0 {
            return Err(LoaderError::ZeroImageSize);
        }

        let preferred_base = BaseAddress::new(pe.image_base as usize);

        // Try to map at the preferred base address first.
        let actual_base = alloc_image(preferred_base, image_size)?;

        let relocation_delta = actual_base.delta(preferred_base);
        debug!(
            preferred_base = format_args!("{preferred_base}"),
            actual_base = format_args!("{actual_base}"),
            relocation_delta,
            image_size = format_args!("{image_size:#x}"),
            "allocated image memory"
        );

        let file_bytes = parsed.file_bytes();

        // Copy PE headers into the base of the mapped region.
        let headers_size = pe
            .header
            .optional_header
            .map(|oh| oh.windows_fields.size_of_headers as usize)
            .unwrap_or(0);
        if headers_size > 0 && headers_size <= file_bytes.len() && headers_size <= image_size {
            unsafe {
                ptr::copy_nonoverlapping(
                    file_bytes.as_ptr(),
                    actual_base.as_mut_ptr(),
                    headers_size,
                );
            }
            debug!(
                headers_size = format_args!("{headers_size:#x}"),
                "copied PE headers"
            );
        }

        // Copy each section into the mapped image.
        copy_sections(actual_base, &pe.sections, file_bytes, image_size)?;

        // Apply base relocations if we didn't load at the preferred address.
        if relocation_delta != 0 {
            apply_relocations(actual_base, pe, parsed.format, relocation_delta, image_size)?;
        }

        // NOTE: Memory protections are NOT set here. The image remains
        // read-write so that import resolution can write to the IAT.
        // Call `protect()` after resolving imports.

        Ok(LoadedImage {
            base: actual_base,
            size: image_size,
            relocation_delta,
            mapping_owned: true,
        })
    }

    /// Wrap a mapping this handle never owns. The module table's record, or
    /// the launcher's own mapping, keeps the image mapped; this handle only
    /// reads through it. The re-patch pass takes an image already mapped
    /// under the same guest-visible base and size (issue #62), and dropping
    /// this handle leaves the mapping where it is.
    ///
    /// # Safety
    /// `base` and `size` must name a mapped, readable PE image that stays
    /// mapped for as long as the returned handle lives.
    pub unsafe fn borrowed_mapping(base: usize, size: usize) -> Self {
        LoadedImage {
            base: BaseAddress::new(base),
            size,
            relocation_delta: 0,
            mapping_owned: false,
        }
    }

    /// Set the final memory protections on each PE section.
    ///
    /// Must be called after import resolution has patched the IAT, since
    /// the IAT typically lives in a read-only section (`.rdata` / `.idata`).
    pub fn protect(&self, pe: &PE) -> Result<(), LoaderError> {
        set_section_protections(self.base, &pe.sections, self.size)
    }
}

impl Drop for LoadedImage {
    fn drop(&mut self) {
        if self.mapping_owned && !self.base.is_null() {
            unsafe {
                let _ = mman::munmap(
                    NonNull::new(self.base.as_mut_ptr() as *mut libc::c_void).unwrap(),
                    self.size,
                );
            }
        }
    }
}

/// Allocate a contiguous region of virtual memory for the PE image.
/// Tries the preferred base first; falls back to any available address.
fn alloc_image(preferred_base: BaseAddress, size: usize) -> Result<BaseAddress, LoaderError> {
    // First, try mapping at the preferred base address.
    if !preferred_base.is_null() {
        let result = unsafe {
            mman::mmap_anonymous(
                std::num::NonZeroUsize::new(preferred_base.as_usize()),
                size.try_into().map_err(|_| LoaderError::ZeroImageSize)?,
                mman::ProtFlags::PROT_READ | mman::ProtFlags::PROT_WRITE,
                mman::MapFlags::MAP_PRIVATE | mman::MapFlags::MAP_FIXED_NOREPLACE,
            )
        };

        if let Ok(ptr) = result {
            return Ok(BaseAddress::from_ptr(ptr.as_ptr()));
        }
        debug!(
            preferred_base = format_args!("{preferred_base}"),
            "preferred base unavailable, mapping at arbitrary address"
        );
    }

    // Fallback: let the kernel choose an address.
    let ptr = unsafe {
        mman::mmap_anonymous(
            None,
            size.try_into().map_err(|_| LoaderError::ZeroImageSize)?,
            mman::ProtFlags::PROT_READ | mman::ProtFlags::PROT_WRITE,
            mman::MapFlags::MAP_PRIVATE,
        )
    }?;

    Ok(BaseAddress::from_ptr(ptr.as_ptr()))
}

/// Copy each PE section's raw data into the mapped image at its virtual address.
fn copy_sections(
    base: BaseAddress,
    sections: &[section_table::SectionTable],
    file_bytes: &[u8],
    image_size: usize,
) -> Result<(), LoaderError> {
    for section in sections {
        let name = section_name(section);
        let rva = RelativeVirtualAddress::new(section.virtual_address);
        let file_off = FileOffset::new(section.pointer_to_raw_data);
        let raw_size = section.size_of_raw_data as usize;
        let virtual_size = section.virtual_size as usize;

        // Determine how many bytes to actually copy (min of raw size and virtual size).
        let copy_size = raw_size.min(virtual_size);

        if raw_size > 0 {
            let raw_end = file_off.as_usize() + raw_size;
            if raw_end > file_bytes.len() {
                return Err(LoaderError::SectionOutOfBounds {
                    name,
                    offset: file_off.as_u32(),
                    end: raw_end as u32,
                    file_len: file_bytes.len(),
                });
            }

            if rva.as_usize() + copy_size > image_size {
                warn!(
                    name,
                    rva = format_args!("{rva}"),
                    copy_size = format_args!("{copy_size:#x}"),
                    "section exceeds image size, skipping"
                );
                continue;
            }

            unsafe {
                let dest = base.offset(rva);
                ptr::copy_nonoverlapping(
                    file_bytes.as_ptr().add(file_off.as_usize()),
                    dest.as_mut_ptr(),
                    copy_size,
                );
            }
        }

        // If virtual_size > raw_size, the remainder is already zero (mmap gives zeroed pages).

        debug!(
            name,
            rva = format_args!("{rva}"),
            raw_size = format_args!("{raw_size:#x}"),
            virtual_size = format_args!("{virtual_size:#x}"),
            "mapped section"
        );
    }

    Ok(())
}

/// Apply base relocations when the image was loaded at a different address
/// than its preferred image base.
fn apply_relocations(
    base: BaseAddress,
    pe: &goblin::pe::PE,
    pe_format: PeFormat,
    delta: i64,
    image_size: usize,
) -> Result<(), LoaderError> {
    let reloc_data = match &pe.relocation_data {
        Some(data) => data,
        None => {
            warn!("image needs relocation but has no relocation data");
            return Ok(());
        }
    };

    let mut count: usize = 0;

    for block_result in reloc_data.blocks() {
        let block = block_result.map_err(|e| LoaderError::RelocationParse(e.to_string()))?;
        let block_rva = RelativeVirtualAddress::new(block.rva);

        for word_result in block.words() {
            let word = word_result.map_err(|e| LoaderError::RelocationParse(e.to_string()))?;
            let reloc_type = word.reloc_type();
            let offset = word.offset() as u32;
            let rva = block_rva.add(offset);

            let applied = match pe_format {
                PeFormat::Pe32Plus => {
                    apply_relocation_pe32_plus(base, delta, image_size, reloc_type, rva)?
                }
                PeFormat::Pe32 => apply_relocation_pe32(base, delta, image_size, reloc_type, rva)?,
            };

            if applied {
                count += 1;
            }
        }
    }

    debug!(count, delta, "applied base relocations");
    Ok(())
}

fn apply_relocation_pe32_plus(
    base: BaseAddress,
    delta: i64,
    image_size: usize,
    reloc_type: u8,
    rva: RelativeVirtualAddress,
) -> Result<bool, LoaderError> {
    match reloc_type as u16 {
        relocation::IMAGE_REL_BASED_ABSOLUTE => {
            // Padding entry, skip.
            Ok(false)
        }
        relocation::IMAGE_REL_BASED_DIR64 => {
            if rva.as_usize() + 8 > image_size {
                warn!(
                    rva = format_args!("{rva}"),
                    "DIR64 relocation out of bounds, skipping"
                );
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u64;
                let value = ptr::read_unaligned(ptr);
                ptr::write_unaligned(ptr, (value as i64 + delta) as u64);
            }
            Ok(true)
        }
        relocation::IMAGE_REL_BASED_HIGHLOW => {
            if rva.as_usize() + 4 > image_size {
                warn!(
                    rva = format_args!("{rva}"),
                    "HIGHLOW relocation out of bounds, skipping"
                );
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u32;
                let value = ptr::read_unaligned(ptr);
                ptr::write_unaligned(ptr, (value as i64 + delta) as u32);
            }
            Ok(true)
        }
        relocation::IMAGE_REL_BASED_HIGH => {
            if rva.as_usize() + 2 > image_size {
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u16;
                let value = ptr::read_unaligned(ptr) as i32;
                let adjusted = value + (delta >> 16) as i32;
                ptr::write_unaligned(ptr, adjusted as u16);
            }
            Ok(true)
        }
        relocation::IMAGE_REL_BASED_LOW => {
            if rva.as_usize() + 2 > image_size {
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u16;
                let value = ptr::read_unaligned(ptr) as i32;
                let adjusted = value + (delta & 0xFFFF) as i32;
                ptr::write_unaligned(ptr, adjusted as u16);
            }
            Ok(true)
        }
        _ => Err(LoaderError::UnsupportedRelocation(
            reloc_type,
            rva.as_usize() as u64,
        )),
    }
}

fn apply_relocation_pe32(
    base: BaseAddress,
    delta: i64,
    image_size: usize,
    reloc_type: u8,
    rva: RelativeVirtualAddress,
) -> Result<bool, LoaderError> {
    match reloc_type as u16 {
        relocation::IMAGE_REL_BASED_ABSOLUTE => {
            // Padding entry, skip.
            Ok(false)
        }
        relocation::IMAGE_REL_BASED_HIGHLOW => {
            if rva.as_usize() + 4 > image_size {
                warn!(
                    rva = format_args!("{rva}"),
                    "HIGHLOW relocation out of bounds, skipping"
                );
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u32;
                let value = ptr::read_unaligned(ptr);
                ptr::write_unaligned(ptr, (value as i64 + delta) as u32);
            }
            Ok(true)
        }
        relocation::IMAGE_REL_BASED_HIGH => {
            if rva.as_usize() + 2 > image_size {
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u16;
                let value = ptr::read_unaligned(ptr) as i32;
                let adjusted = value + (delta >> 16) as i32;
                ptr::write_unaligned(ptr, adjusted as u16);
            }
            Ok(true)
        }
        relocation::IMAGE_REL_BASED_LOW => {
            if rva.as_usize() + 2 > image_size {
                return Ok(false);
            }
            unsafe {
                let ptr = base.offset(rva).as_mut_ptr() as *mut u16;
                let value = ptr::read_unaligned(ptr) as i32;
                let adjusted = value + (delta & 0xFFFF) as i32;
                ptr::write_unaligned(ptr, adjusted as u16);
            }
            Ok(true)
        }
        _ => Err(LoaderError::UnsupportedRelocation(
            reloc_type,
            rva.as_usize() as u64,
        )),
    }
}

/// The protection `set_section_protections` leaves on the page holding
/// `rva`: the same walk over the section records, taking the last record
/// that covers `rva` because that is the record the protections settle on
/// when a page sits at a section boundary. The re-patch pass restores an
/// IAT page to exactly this after rewriting it (issue #62). An `rva` no
/// section covers comes back readable, never writable.
pub(crate) fn section_prot_for_rva(pe: &PE, rva: usize, image_size: usize) -> mman::ProtFlags {
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize };
    let floor_to_page = |addr: usize| addr / page_size * page_size;
    let rva_page = floor_to_page(rva);
    pe.sections
        .iter()
        .rev()
        .find(|section| {
            let virtual_size = section.virtual_size as usize;
            let start = section.virtual_address as usize;
            let end = start + virtual_size;
            if virtual_size == 0 || end > image_size {
                return false;
            }
            // The page range `set_section_protections` mprotects for this
            // section, matched page-for-page like it does.
            let start_page = floor_to_page(start);
            let end_page = floor_to_page(end + page_size - 1);
            start_page <= rva_page && rva_page < end_page
        })
        .map(|section| section_characteristics_to_prot(section.characteristics))
        .unwrap_or(mman::ProtFlags::PROT_READ)
}

/// Translate PE section characteristics to mmap protection flags.
fn section_characteristics_to_prot(characteristics: u32) -> mman::ProtFlags {
    let mut prot = mman::ProtFlags::empty();

    if characteristics & section_table::IMAGE_SCN_MEM_READ != 0 {
        prot |= mman::ProtFlags::PROT_READ;
    }
    if characteristics & section_table::IMAGE_SCN_MEM_WRITE != 0 {
        prot |= mman::ProtFlags::PROT_WRITE;
    }
    if characteristics & section_table::IMAGE_SCN_MEM_EXECUTE != 0 {
        prot |= mman::ProtFlags::PROT_EXEC;
    }

    // Sections must be at least readable.
    if prot.is_empty() {
        prot = mman::ProtFlags::PROT_READ;
    }

    prot
}

/// Set the final memory protections on each section after relocations are applied.
fn set_section_protections(
    base: BaseAddress,
    sections: &[section_table::SectionTable],
    image_size: usize,
) -> Result<(), LoaderError> {
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize };

    for section in sections {
        let rva = RelativeVirtualAddress::new(section.virtual_address);
        let virtual_size = section.virtual_size as usize;

        if virtual_size == 0 || rva.as_usize() + virtual_size > image_size {
            continue;
        }

        // Align to page boundaries for mprotect.
        let section_start = base.offset(rva);
        let aligned_start = section_start.align_down(page_size);
        let aligned_end = section_start.add(virtual_size).align_up(page_size);
        let aligned_size = aligned_end.as_usize() - aligned_start.as_usize();

        let prot = section_characteristics_to_prot(section.characteristics);

        unsafe {
            mman::mprotect(
                NonNull::new(aligned_start.as_mut_ptr() as *mut libc::c_void).unwrap(),
                aligned_size,
                prot,
            )?;
        }

        debug!(
            name = section_name(section),
            rva = format_args!("{rva}"),
            size = format_args!("{aligned_size:#x}"),
            prot = format_args!("{prot:?}"),
            "set section protection"
        );
    }

    Ok(())
}

/// Extract a section name as a String from its raw bytes.
fn section_name(section: &section_table::SectionTable) -> String {
    if let Some(ref real_name) = section.real_name {
        return real_name.clone();
    }
    let name_bytes = &section.name;
    let len = name_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(name_bytes.len());
    String::from_utf8_lossy(&name_bytes[..len]).into_owned()
}
