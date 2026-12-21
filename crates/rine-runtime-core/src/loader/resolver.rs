//! Import resolution - resolves PE imports against rine-dlls Rust implementations
//! and writes function pointers into the loaded image's Import Address Table (IAT).

use std::ptr;

use goblin::pe::PE;
use goblin::pe::import::SyntheticImportLookupTableEntry;
use nix::sys::mman;
use rine_dlls::{DllRegistry, LookupResult};
use rine_types::memory::{RelativeVirtualAddress, VirtualAddress};
use thiserror::Error;
use tracing::{debug, info, warn};

use super::memory::{self, LoadedImage};
use crate::pe::delay_imports::{self, DelayThunk};
use crate::pe::parser::PeFormat;

#[derive(Debug, Error)]
pub enum ResolverError {
    #[error("unimplemented imports detected: {imports:?}")]
    UnimplementedImports {
        imports: Vec<String>,
        report: ResolutionReport,
    },

    #[error("IAT write at {va} is outside the loaded image bounds")]
    IatOutOfBounds { va: VirtualAddress },

    #[error("no import data found in PE")]
    NoImportData,

    #[error("failed to make IAT section writable: {0}")]
    MprotectFailed(#[from] nix::Error),

    #[error("delay-import directory could not be parsed: {0}")]
    MalformedDelayImports(#[from] delay_imports::DelayImportError),
}

/// Summary of import resolution for one DLL.
#[derive(Debug, Clone)]
pub enum ImportResolutionKind {
    Implemented,
    Partial,
    Stubbed,
    Unimplemented,
}

#[derive(Debug, Clone)]
pub struct ImportResolutionEntry {
    pub name: String,
    pub kind: ImportResolutionKind,
}

#[derive(Debug, Clone)]
pub struct DllResolutionSummary {
    pub dll_name: String,
    /// Whether this summary resolved the delay-import directory rather than
    /// the ordinary one. The two kernel32.dll summaries, one per directory,
    /// report apart by this flag (issue #22).
    pub delay_load: bool,
    pub resolved: usize,
    pub partial: usize,
    pub stubbed: usize,
    pub unimplemented: usize,
    pub imports: Vec<ImportResolutionEntry>,
}

/// Summary of the entire import resolution pass.
#[derive(Debug, Clone)]
pub struct ResolutionReport {
    pub dll_summaries: Vec<DllResolutionSummary>,
    pub total_resolved: usize,
    pub total_partial: usize,
    pub total_stubbed: usize,
    pub total_unimplemented: usize,
}

impl ResolutionReport {
    /// Fold a second pass's summaries into this report: the loader resolves
    /// the ordinary imports and the delay directory as separate passes, but
    /// reports one resolution summary (issue #22).
    pub fn merge(&mut self, other: Self) {
        self.dll_summaries.extend(other.dll_summaries);
        self.total_resolved += other.total_resolved;
        self.total_partial += other.total_partial;
        self.total_stubbed += other.total_stubbed;
        self.total_unimplemented += other.total_unimplemented;
    }
}

/// One import slot's function, as named by the lookup table.
#[derive(Debug)]
pub enum ImportedFunction<'a> {
    Name(&'a str),
    Ordinal(u16),
}

/// Resolve all imports in a loaded PE image, writing function pointers into the IAT.
///
/// This function:
/// 1. Iterates the PE's import directory entries
/// 2. For each imported DLL, looks up each function by name or ordinal in the `DllRegistry`
/// 3. Writes the resolved function pointer (or stub) into the IAT slot in mapped memory
///
/// The IAT must be writable when this is called. Typically this runs before
/// `set_section_protections` finalizes memory permissions, or the caller
/// temporarily makes the IAT writable.
pub fn resolve_imports(
    image: &LoadedImage,
    pe: &PE,
    pe_format: PeFormat,
    registry: &DllRegistry,
) -> Result<ResolutionReport, ResolverError> {
    resolve_imports_with_lookup(
        image,
        pe,
        pe_format,
        &mut |dll_name, function| match function {
            ImportedFunction::Name(name) => registry.resolve_by_name(dll_name, name),
            ImportedFunction::Ordinal(ordinal) => registry.resolve_by_ordinal(dll_name, ordinal),
        },
    )
}

/// The same pass over the import directory as [`resolve_imports`], with the
/// lookup moved into the caller's hands. The loader resolves an exe's imports
/// through the DLL registry; a `LoadLibrary` load also consults the modules
/// it already mapped, whose exports live in mapped memory rather than in the
/// registry.
pub fn resolve_imports_with_lookup(
    image: &LoadedImage,
    pe: &PE,
    pe_format: PeFormat,
    lookup: &mut dyn FnMut(&str, ImportedFunction<'_>) -> LookupResult,
) -> Result<ResolutionReport, ResolverError> {
    let import_data = pe.import_data.as_ref().ok_or(ResolverError::NoImportData)?;

    let image_size = image.size();
    let base = image.base();
    let mut report = ResolutionReport {
        dll_summaries: Vec::new(),
        total_resolved: 0,
        total_partial: 0,
        total_stubbed: 0,
        total_unimplemented: 0,
    };
    let mut unimplemented_imports = Vec::new();

    for entry in &import_data.import_data {
        let dll_name = entry.name;
        let iat_rva = entry.import_directory_entry.import_address_table_rva;

        debug!(
            dll = dll_name,
            iat_rva = format_args!("{iat_rva:#x}"),
            "resolving imports"
        );

        let mut summary = DllResolutionSummary {
            dll_name: dll_name.to_string(),
            delay_load: false,
            resolved: 0,
            partial: 0,
            stubbed: 0,
            unimplemented: 0,
            imports: Vec::new(),
        };

        // A DLL unknown to every provider leaves its slots for the lookup to
        // stub: the exe path stubs them, a LoadLibrary load refuses the load.

        let lookup_table = match &entry.import_lookup_table {
            Some(table) => table,
            None => {
                warn!(dll = dll_name, "no import lookup table, skipping");
                continue;
            }
        };

        let entry_size = iat_entry_size(pe_format);

        for (i, lookup_entry) in lookup_table.iter().enumerate() {
            let iat_slot_rva = RelativeVirtualAddress::new(iat_rva + (i as u32) * entry_size);
            let iat_slot_va = base.offset(iat_slot_rva);

            // Bounds check: ensure the entry write is within the image.
            if iat_slot_rva.as_usize() + entry_size as usize > image_size {
                return Err(ResolverError::IatOutOfBounds { va: iat_slot_va });
            }

            let (func_name, result) = match lookup_entry {
                SyntheticImportLookupTableEntry::HintNameTableRVA((_rva, hint_entry)) => {
                    let name = hint_entry.name;
                    let result = lookup(dll_name, ImportedFunction::Name(name));
                    (name.to_string(), result)
                }
                SyntheticImportLookupTableEntry::OrdinalNumber(ordinal) => {
                    let result = lookup(dll_name, ImportedFunction::Ordinal(*ordinal));
                    (format!("#{ordinal}"), result)
                }
            };

            if let Some(pair) = write_import_slot(
                "",
                dll_name,
                func_name,
                result,
                iat_slot_va,
                pe_format,
                &mut summary,
            ) {
                unimplemented_imports.push(pair);
            }
        }

        info!(
            dll = dll_name,
            resolved = summary.resolved,
            partial = summary.partial,
            stubbed = summary.stubbed,
            unimplemented = summary.unimplemented,
            "import resolution complete"
        );

        report.total_resolved += summary.resolved;
        report.total_partial += summary.partial;
        report.total_stubbed += summary.stubbed;
        report.total_unimplemented += summary.unimplemented;
        report.dll_summaries.push(summary);
    }

    if !unimplemented_imports.is_empty() {
        return Err(ResolverError::UnimplementedImports {
            imports: unimplemented_imports,
            report,
        });
    }

    info!(
        total_resolved = report.total_resolved,
        total_partial = report.total_partial,
        total_stubbed = report.total_stubbed,
        total_unimplemented = report.total_unimplemented,
        dlls = report.dll_summaries.len(),
        "all imports resolved"
    );

    Ok(report)
}

/// Resolve the image's delay-import directory into one summary per delay
/// DLL, shaped like the summaries the ordinary pass builds.
///
/// Delay imports normally bind through a helper stub (`__delayLoadHelper2`)
/// that runs on the guest's first call into the export. rine parses the
/// delay directory itself and pre-resolves it at load time instead, so the
/// guest's first call reads a function address out of an IAT slot that was
/// null in the linked image (issue #22). A delay directory that names no
/// DLL resolves nothing and reports nothing.
///
/// Unlike ordinary imports, an unimplemented delay import never fails the
/// load. Windows binds a delay import on the guest's first call through
/// its slot, so a load rine failed to resolve would still run under
/// Windows: rine refuses here what Windows allows. The slot gets the stub
/// the registry falls back to, and the summary counts the import's
/// maturity; only a call through the slot trips, and there the slot obeys
/// the disposition the config file's runtime section names (issue #32).
pub fn resolve_delay_imports(
    image: &LoadedImage,
    pe: &PE,
    pe_format: PeFormat,
    registry: &DllRegistry,
) -> Result<ResolutionReport, ResolverError> {
    let dlls = delay_imports::delay_imports(image.bytes(), pe, pe_format)?;
    let base = image.base();
    let image_size = image.size();
    let mut report = ResolutionReport {
        dll_summaries: Vec::new(),
        total_resolved: 0,
        total_partial: 0,
        total_stubbed: 0,
        total_unimplemented: 0,
    };
    let entry_size = iat_entry_size(pe_format);

    for dll in dlls {
        let dll_name = dll.dll_name.as_str();
        let mut summary = DllResolutionSummary {
            dll_name: dll.dll_name.clone(),
            delay_load: true,
            resolved: 0,
            partial: 0,
            stubbed: 0,
            unimplemented: 0,
            imports: Vec::new(),
        };

        for (index, thunk) in dll.thunks.iter().enumerate() {
            let slot_rva = RelativeVirtualAddress::new(dll.iat_rva + (index as u32) * entry_size);
            if slot_rva.as_usize() + entry_size as usize > image_size {
                return Err(ResolverError::IatOutOfBounds {
                    va: base.offset(slot_rva),
                });
            }
            let iat_slot_va = base.offset(slot_rva);

            let (func_name, result) = match thunk {
                DelayThunk::Name(name) => (name.clone(), registry.resolve_by_name(dll_name, name)),
                DelayThunk::Ordinal(ordinal) => (
                    format!("#{ordinal}"),
                    registry.resolve_by_ordinal(dll_name, *ordinal),
                ),
            };
            // The delay pass never fails the load (see the doc above), so
            // an unimplemented lookup counts into the summary and stays here.
            let _ = write_import_slot(
                "delay ",
                dll_name,
                func_name,
                result,
                iat_slot_va,
                pe_format,
                &mut summary,
            );
        }

        info!(
            dll = dll_name,
            resolved = summary.resolved,
            partial = summary.partial,
            stubbed = summary.stubbed,
            unimplemented = summary.unimplemented,
            "delay import resolution complete"
        );

        report.total_resolved += summary.resolved;
        report.total_partial += summary.partial;
        report.total_stubbed += summary.stubbed;
        report.total_unimplemented += summary.unimplemented;
        report.dll_summaries.push(summary);
    }

    Ok(report)
}

/// Log one import lookup, count its maturity into the DLL's summary, and
/// write the function pointer the registry answered with into the IAT slot.
/// Returns the `dll!function` name when the lookup came back unimplemented,
/// leaving the caller the choice of failing the load for it or counting on
/// it. `pass` names the directory the lookup came from: empty for the
/// ordinary imports, "delay " for the delay-import pass.
fn write_import_slot(
    pass: &str,
    dll_name: &str,
    func_name: String,
    result: LookupResult,
    iat_slot_va: VirtualAddress,
    pe_format: PeFormat,
    summary: &mut DllResolutionSummary,
) -> Option<String> {
    match result {
        LookupResult::Found(func) => {
            debug!(
                dll = dll_name,
                func = func_name,
                addr = format_args!("{iat_slot_va}"),
                "resolved {pass}import"
            );
            summary.resolved += 1;
            summary.imports.push(ImportResolutionEntry {
                name: func_name,
                kind: ImportResolutionKind::Implemented,
            });
            write_iat_entry(iat_slot_va, func as usize, pe_format);
        }
        LookupResult::Partial(func) => {
            warn!(
                dll = dll_name,
                func = func_name,
                "partial {pass}import implementation"
            );
            summary.partial += 1;
            summary.imports.push(ImportResolutionEntry {
                name: func_name,
                kind: ImportResolutionKind::Partial,
            });
            write_iat_entry(iat_slot_va, func as usize, pe_format);
        }
        LookupResult::Stub(func) => {
            warn!(
                dll = dll_name,
                func = func_name,
                "stub {pass}import implementation"
            );
            summary.stubbed += 1;
            summary.imports.push(ImportResolutionEntry {
                name: func_name,
                kind: ImportResolutionKind::Stubbed,
            });
            write_iat_entry(iat_slot_va, func as usize, pe_format);
        }
        LookupResult::Unimplemented(func) => {
            warn!(
                dll = dll_name,
                func = func_name,
                addr = format_args!("{iat_slot_va}"),
                "unimplemented {pass}import"
            );
            summary.unimplemented += 1;
            summary.imports.push(ImportResolutionEntry {
                name: func_name.clone(),
                kind: ImportResolutionKind::Unimplemented,
            });
            write_iat_entry(iat_slot_va, func as usize, pe_format);
            return Some(format!("{dll_name}!{func_name}"));
        }
    }
    None
}

/// Write a function pointer into an IAT slot in the loaded image.
///
/// # Safety
/// The caller must ensure `va` points to a valid, writable IAT slot
/// (4 bytes for PE32, 8 bytes for PE32+) within the loaded image's memory region.
fn write_iat_entry(va: VirtualAddress, func_addr: usize, pe_format: PeFormat) {
    match pe_format {
        PeFormat::Pe32Plus => unsafe {
            let slot = va.as_mut_ptr() as *mut u64;
            ptr::write_unaligned(slot, func_addr as u64);
        },
        PeFormat::Pe32 => unsafe {
            let slot = va.as_mut_ptr() as *mut u32;
            ptr::write_unaligned(slot, func_addr as u32);
        },
    }
}

fn iat_entry_size(pe_format: PeFormat) -> u32 {
    match pe_format {
        PeFormat::Pe32 => 4,
        PeFormat::Pe32Plus => 8,
    }
}

/// One IAT page range the re-patch pass touches: its pages get writable
/// while the pass rewrites the slots, and land back at the section-record
/// protection `restore_prot` names when the pass is done.
struct IatRegion {
    aligned_start: usize,
    size: usize,
    restore_prot: mman::ProtFlags,
}

/// Rerun the ordinary-import resolution pass over an image whose imports
/// already bound, with a lookup that may answer what a provider registered
/// after the bind (issue #62).
///
/// The pass counts the same way the load-time pass does: every import slot
/// the fresh lookup answers overwrites the answer sitting there, so the
/// guest's next call through that slot reaches the late provider. The pass
/// makes the IAT's page range writable, then restores the protection the
/// section records name — the same mapping `LoadedImage::protect` applies.
/// An image still mid-bind has writable memory and no section protections
/// yet; the pass leaves it exactly as the records name, and the load's own
/// `protect` call applies those permissions afterwards.
///
/// Delay-import slots keep their load-time answers: this pass reruns the
/// ordinary imports alone, per the #56 design of record.
pub fn repatch_bound_image_imports(
    image: &LoadedImage,
    pe: &PE,
    pe_format: PeFormat,
    lookup: &mut dyn FnMut(&str, ImportedFunction<'_>) -> LookupResult,
) -> Result<ResolutionReport, ResolverError> {
    let import_data = pe.import_data.as_ref().ok_or(ResolverError::NoImportData)?;
    let entry_size = iat_entry_size(pe_format) as usize;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    let base = image.base();

    // One record per import directory entry: every IAT range the pass is
    // about to rewrite, keyed to the protection record of the section
    // covering it. Where two sections share a page the same record wins
    // that `set_section_protections` already takes.
    let mut regions: Vec<IatRegion> = Vec::new();
    for entry in &import_data.import_data {
        let Some(table) = &entry.import_lookup_table else {
            continue;
        };
        let iat_rva = entry.import_directory_entry.import_address_table_rva;
        let restore_prot = memory::section_prot_for_rva(pe, iat_rva as usize, image.size());
        let iat_start = base.offset(RelativeVirtualAddress::new(iat_rva));
        let range_start = iat_start.align_down(page_size);
        let range_end = iat_start.add(table.len() * entry_size).align_up(page_size);
        let size = range_end.as_usize() - range_start.as_usize();
        // SAFETY: the pages named by the aligned range fall inside the
        // mapped image; the bounds check below the pass reports their
        // slots to, and mprotect faults a range outside the mapping.
        unsafe {
            mman::mprotect(
                std::ptr::NonNull::new(range_start.as_mut_ptr() as *mut libc::c_void).unwrap(),
                size,
                mman::ProtFlags::PROT_READ | mman::ProtFlags::PROT_WRITE,
            )?;
        }
        regions.push(IatRegion {
            aligned_start: range_start.as_usize(),
            size,
            restore_prot,
        });
    }

    let result = resolve_imports_with_lookup(image, pe, pe_format, lookup);

    // Every page the pass touched goes back to the protection its section
    // record names, even when the pass itself gave up halfway (issue #62).
    for region in &regions {
        // SAFETY: same mapped-range pages the write pass touched; the
        // restore returns them to the section record's protection.
        let restored = unsafe {
            mman::mprotect(
                std::ptr::NonNull::new(region.aligned_start as *mut libc::c_void).unwrap(),
                region.size,
                region.restore_prot,
            )
        };
        if let Err(e) = restored {
            warn!(
                address = format_args!("{:#x}", region.aligned_start),
                error = %e,
                "failed to restore IAT page protection after re-patch"
            );
        }
    }

    result
}
