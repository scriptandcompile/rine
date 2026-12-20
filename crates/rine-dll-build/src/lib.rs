use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use syn::{
    Attribute, Expr, ExprArray, ExprCall, ExprLit, ExprMacro, ExprReference, ExprStruct, File,
    FnArg, ImplItem, ImplItemFn, Item, ItemImpl, Lit, Meta, ReturnType, Signature, Type,
    Visibility,
};

pub fn validate_current_crate() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"));
    validate_crate(&manifest_dir);
}

/// Generate trait method implementations from attributes.
/// Writes to OUT_DIR/dll_plugin_generated.rs
pub fn generate_metadata_code() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is not set"));

    let lib_rs = manifest_dir.join("src/lib.rs");
    println!("cargo:rerun-if-changed={}", lib_rs.display());

    let source = fs::read_to_string(&lib_rs)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", lib_rs.display()));
    let file = syn::parse_file(&source)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", lib_rs.display()));

    let default_dll_names = collect_plugin_dll_names(&file)
        .unwrap_or_else(|error| panic!("failed to collect DLL names: {error}"));

    let (attribute_exports, failures) = parse_attribute_exports(&manifest_dir, &default_dll_names)
        .unwrap_or_else(|error| panic!("failed to parse attributes: {error}"));

    if !failures.is_empty() {
        let mut message = "attribute parsing failures:".to_string();
        for failure in failures {
            message.push('\n');
            message.push_str(&failure);
        }
        panic!("{message}");
    }

    // Issue #37: the exports left unwrapped are reported as build warnings,
    // so an oracle maintainer reads exactly which slice of the API surface
    // the trace does not cover yet. Warnings never fail the build.
    let reports = unwrapped_reports(&attribute_exports);
    if !reports.is_empty() {
        println!(
            "cargo:warning={} exports keep their bare registration: no recording wrapper, no ApiCall event",
            reports.len()
        );
        for report in reports {
            println!("cargo:warning={report}");
        }
    }

    let (exports_expr, stubs_expr, partials_expr) = generate_trait_methods(&attribute_exports);
    let exports_path = out_dir.join("dll_plugin_generated.rs");
    let stubs_path = out_dir.join("dll_plugin_generated_stubs.rs");
    let partials_path = out_dir.join("dll_plugin_generated_partials.rs");

    fs::write(&exports_path, &exports_expr)
        .unwrap_or_else(|error| panic!("failed to write {}: {error}", exports_path.display()));
    fs::write(&stubs_path, &stubs_expr)
        .unwrap_or_else(|error| panic!("failed to write {}: {error}", stubs_path.display()));
    fs::write(&partials_path, &partials_expr)
        .unwrap_or_else(|error| panic!("failed to write {}: {error}", partials_path.display()));
}

pub fn validate_crate(manifest_dir: &Path) {
    let lib_rs = manifest_dir.join("src/lib.rs");
    println!("cargo:rerun-if-changed={}", lib_rs.display());

    let source = fs::read_to_string(&lib_rs)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", lib_rs.display()));
    let file = syn::parse_file(&source)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", lib_rs.display()));

    let (failures, warnings) = find_duplicate_metadata(manifest_dir, &file)
        .unwrap_or_else(|error| panic!("failed to validate {}: {error}", lib_rs.display()));

    for warning in warnings {
        println!("cargo:warning={warning}");
    }

    if failures.is_empty() {
        return;
    }

    let mut message = format!("duplicate DLL metadata detected in {}", lib_rs.display());
    for failure in failures {
        message.push_str("\n\n");
        message.push_str(&failure);
    }
    panic!("{message}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ExportStatus {
    Implemented,
    Partial,
    Stubbed,
}

impl ExportStatus {
    fn as_label(self) -> &'static str {
        match self {
            ExportStatus::Implemented => "implemented",
            ExportStatus::Partial => "partial",
            ExportStatus::Stubbed => "stubbed",
        }
    }

    fn from_method_kind(kind: &str) -> Option<Self> {
        match kind {
            "exports" => Some(Self::Implemented),
            "partials" => Some(Self::Partial),
            "stubs" => Some(Self::Stubbed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct AttributeExport {
    export_name: String,
    symbol_path: String,
    kind: AttributeExportKind,
    dll_names: Vec<String>,
    status: ExportStatus,
    /// The ordinal a function export answers lookups by, when `#[ordinal]`
    /// declares one (issue #21).
    ordinal: Option<u16>,
    /// The declared signature of a function export, when its status reaches
    /// the registry as a function entry (issue #34).
    signature: Option<ExportSignature>,
    source: String,
}

/// What a build script sees of an attributed function's signature: the
/// parameter arity and type spellings, the return spelling, and whether the
/// signature is plain enough for a recorded wrapper (issue #34).
#[derive(Debug, Clone)]
struct ExportSignature {
    /// How many parameters the export takes; the wrapper mirrors each as a
    /// scalar slot.
    arity: usize,
    /// The return type as spelled in the source; `None` for a void export.
    returns: Option<String>,
    /// The `extern` ABI as spelled in the source, e.g. `win64` or `stdcall`.
    abi: String,
    /// True when every parameter and the return are plain scalars or
    /// named seams: any pointer, a fixed-width integer as spelled or
    /// through a real type alias like `ATOM` or `LPARAM`, or a handle
    /// spelling the vocabulary carries through its raw seam (issue #39).
    /// A spelling the vocabulary does not know keeps the bare entry, so
    /// codegen registers a recording wrapper instead of the bare function
    /// only for the plain and known-shape spellings.
    wrapable: bool,
    /// The seam-vocabulary parameters, aligned with the wrapper's slot
    /// list: each `Some` entry builds its seam type from the slot through
    /// the `from_raw` seam (or the `pub` field), and each `None` parameter
    /// travels as-is through an `as _` cast (issue #39).
    param_seams: Vec<Option<&'static NamedSeam>>,
    /// Set when the return names a seam whose `as_raw` answer the wrapper
    /// widens into the slot type (issue #39).
    return_seam: Option<&'static NamedSeam>,
    /// When `wrapable` is false, why: one reason per float-class slot,
    /// by-value struct parameter, diverging return or other non-scalar
    /// shape, and per extra
    /// fact (variadic signature, missing extern ABI) that keeps the export
    /// out of a wrapper (issue #37). Codegen reports these reasons in the
    /// build warning naming the exports it left unwrapped.
    bare_reasons: Vec<String>,
}

/// The type spellings codegen can carry through a scalar slot: fixed-width
/// integers, real aliases that keep the spelling, pointer aliases like
/// `LPCriticalSection`, and module paths by their full spelling — the
/// callback pointer `common::DLGPROC` and `core::ffi::c_int` included.
/// Handle spellings like `BOOL` and `HANDLE` sit in the vocabulary table
/// below instead: a wrapper cannot `as _` its way in or out of those, so
/// they cross through their raw seams.
const WRAPABLE_SPELLINGS: &[&str] = &[
    "u8",
    "u16",
    "u32",
    "u64",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "isize",
    "c_char",
    "c_schar",
    "c_uchar",
    "c_short",
    "c_ushort",
    "c_int",
    "c_uint",
    "c_long",
    "c_ulong",
    "c_longlong",
    "c_ulonglong",
    "ATOM",
    "LPARAM",
    "LRESULT",
    "WPARAM",
    "LPCriticalSection",
    "LPCCriticalSection",
    "core::ffi::c_int",
    "common::DLGPROC",
];

/// An entry in the seam vocabulary: one of the named seams the recording
/// wrapper carries, by its `#[repr(transparent)] pattern name. `raw` names
/// the backing type and `path` spells the type for the generated
/// conversion. `pub_field` marks the entries the wrapper builds through
/// their `pub` field — `BOOL`, `LCID` and `LCTYPE`. The rest of the
/// entries share a `from_raw`/`as_raw` seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NamedSeam {
    spelling: &'static str,
    path: &'static str,
    raw: &'static str,
    pub_field: bool,
}

/// The named seams whose exports cross the recording wrapper (issue #39):
/// the wrapper builds each such parameter from its scalar slot through
/// `from_raw` (or the `pub` field) and widens a return through `as_raw`
/// before the slot type carries it. Anything this table does not name
/// stays bare, so the issue #37 report keeps naming it and the wrapper
/// never guesses a guest layout.
const SEAM_VOCABULARY: &[NamedSeam] = &[
    NamedSeam {
        spelling: "BOOL",
        path: "rine_types::errors::BOOL",
        raw: "i32",
        pub_field: true,
    },
    NamedSeam {
        spelling: "HACCEL",
        path: "rine_types::handles::HACCEL",
        raw: "usize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HDC",
        path: "rine_types::windows::HDC",
        raw: "usize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HDROP",
        path: "rine_types::windows::HDROP",
        raw: "usize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HFILE",
        path: "rine_types::handles::HFILE",
        raw: "i32",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HGLOBAL",
        path: "rine_types::handles::HGLOBAL",
        raw: "isize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HANDLE",
        path: "rine_types::handles::HANDLE",
        raw: "isize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HINSTANCE",
        path: "rine_types::handles::HINSTANCE",
        raw: "usize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HLOCAL",
        path: "rine_types::handles::HLOCAL",
        raw: "isize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HMENU",
        path: "rine_types::handles::HMENU",
        raw: "isize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HMODULE",
        path: "rine_types::handles::HMODULE",
        raw: "usize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "HWND",
        path: "rine_types::windows::HWND",
        raw: "usize",
        pub_field: false,
    },
    NamedSeam {
        spelling: "LPCSTR",
        path: "rine_types::strings::LPCSTR",
        raw: "*const u8",
        pub_field: false,
    },
    NamedSeam {
        spelling: "LPCWSTR",
        path: "rine_types::strings::LPCWSTR",
        raw: "*const u16",
        pub_field: false,
    },
    NamedSeam {
        spelling: "LPSTR",
        path: "rine_types::strings::LPSTR",
        raw: "*mut u8",
        pub_field: false,
    },
    NamedSeam {
        spelling: "LPWSTR",
        path: "rine_types::strings::LPWSTR",
        raw: "*mut u16",
        pub_field: false,
    },
    NamedSeam {
        spelling: "LCID",
        path: "rine_types::locale::LCID",
        raw: "u32",
        pub_field: true,
    },
    NamedSeam {
        spelling: "LCTYPE",
        path: "rine_types::locale::LCTYPE",
        raw: "u32",
        pub_field: true,
    },
    NamedSeam {
        spelling: "LPSYSTEMTIME",
        path: "rine_types::date_time::LPSYSTEMTIME",
        raw: "*mut SYSTEMTIME",
        pub_field: false,
    },
];

/// The vocabulary entry for a bare spelling, or `None` when the wrapper
/// knows no seam for it.
fn seam_vocab(spelling: &str) -> Option<&'static NamedSeam> {
    SEAM_VOCABULARY
        .iter()
        .find(|entry| entry.spelling == spelling)
}

/// The named seam behind a parameter or return type, if the type spells
/// one bare: pointer types, whose element may be a seam type but travels
/// as-is, answer `None`.
fn seam_for_type(ty: &Type) -> Option<&'static NamedSeam> {
    scalar_type_name(ty)
        .filter(|spelling| !spelling.starts_with('*'))
        .and_then(|spelling| seam_vocab(&spelling))
}

fn scalar_type_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Ptr(pointer) => Some(format!(
            "*{}{}",
            if matches!(pointer.mutability, syn::PointerMutability::Mut(..)) {
                "mut"
            } else {
                "const"
            },
            type_spelling(&pointer.elem)
        )),
        Type::Path(path) => {
            let last = path.path.segments.last()?;
            if !last.arguments.is_empty() || path.path.leading_colon.is_some() {
                return None;
            }
            // Accept a bare spelling like `u32` or `HWND`, and a module
            // path like `common::DLGPROC` by its full spelling: the scalar
            // and vocabulary names never spell module paths, so a path's
            // last segment alone never matches one by accident.
            if path.path.segments.len() == 1 {
                Some(last.ident.to_string())
            } else {
                Some(type_spelling(ty))
            }
        }
        _ => None,
    }
}

/// The float-class spellings no scalar slot carries: floats travel in the
/// architecture's own registers, so a wrapper mirroring integer slots would
/// guess an ABI the guest never made (issue #37).
const FLOAT_CLASS_SPELLINGS: &[&str] = &["f32", "f64", "c_float", "c_double"];

/// The shape of a parameter or return that keeps an export out of a
/// recording wrapper (issue #37): the float class, a type the guest carries
/// by value, and anything else the classifier cannot spell at all.
#[derive(Debug, Clone, Copy)]
enum NonScalarSlot {
    FloatClass,
    ByValueStruct,
    Opaque,
    Diverging,
}

/// Classifies a parameter or return for the wrapper decision: `None` when
/// the slot travels as-is — any pointer, or a spelling the wrapper carries
/// through — and otherwise the shape that keeps the export bare with the
/// spelling the classification report names.
fn non_scalar_slot(ty: &Type) -> Option<(NonScalarSlot, String)> {
    // A diverging return has no slot to carry an answer, and its shape
    // reads nothing like the scalar families.
    if matches!(ty, Type::Never(_)) {
        return Some((NonScalarSlot::Diverging, "!".to_string()));
    }
    match scalar_type_name(ty) {
        // Any pointer, element of any shape, travels as a scalar slot.
        Some(spelling) if spelling.starts_with('*') => None,
        Some(spelling) if WRAPABLE_SPELLINGS.contains(&spelling.as_str()) => None,
        Some(spelling) if FLOAT_CLASS_SPELLINGS.contains(&spelling.as_str()) => {
            Some((NonScalarSlot::FloatClass, spelling))
        }
        // A named seam in the vocabulary crosses the scalar slot through
        // the wrapper's construction, not a bare registration (issue #39).
        Some(spelling) if seam_vocab(&spelling).is_some() => None,
        Some(spelling) => Some((NonScalarSlot::ByValueStruct, spelling)),
        None => Some((NonScalarSlot::Opaque, type_spelling(ty))),
    }
}

/// Builds one bare reason: the slot's shape names the classification, and
/// the position names the parameter or return that carries it, e.g.
/// `float-class parameter \`f64\`` (issue #37).
fn slot_reason(slot: NonScalarSlot, position: &str, spelling: &str) -> String {
    let shape = match slot {
        NonScalarSlot::FloatClass => "float-class",
        NonScalarSlot::ByValueStruct => "by-value struct",
        NonScalarSlot::Opaque => "non-scalar",
        NonScalarSlot::Diverging => "diverging",
    };
    format!("{shape} {position} `{spelling}`")
}

fn type_spelling(ty: &Type) -> String {
    match ty {
        Type::Ptr(pointer) => format!(
            "*{}{}",
            if matches!(pointer.mutability, syn::PointerMutability::Mut(..)) {
                "mut"
            } else {
                "const"
            },
            type_spelling(&pointer.elem)
        ),
        Type::Reference(reference) => format!(
            "&{}{}",
            reference
                .lifetime
                .as_ref()
                .map(|lt| format!("{lt} "))
                .unwrap_or_default(),
            type_spelling(&reference.elem)
        ),
        Type::Path(path) => path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        // A diverging return names its shape in the report rather than
        // leaving it blank.
        Type::Never(_) => "!".to_string(),
        other => {
            // A type we cannot spell is opaque to the classifier: an
            // empty spelling is never a scalar one.
            let _ = other;
            String::new()
        }
    }
}

fn export_signature(sig: &Signature) -> ExportSignature {
    let mut arity = 0;
    let mut bare_reasons = Vec::new();
    let mut param_seams = Vec::new();

    // A variadic signature has no fixed parameter list for a wrapper to
    // mirror, so it keeps its bare registration (issue #37).
    if sig.variadic.is_some() {
        bare_reasons.push("variadic signature".to_string());
    }

    for input in &sig.inputs {
        match input {
            FnArg::Typed(typed) => {
                // Parameter spellings only feed the classification: the
                // wrapper's slot list lands in the emitted shape instead.
                arity += 1;
                param_seams.push(seam_for_type(&typed.ty));
                if let Some((slot, spelling)) = non_scalar_slot(&typed.ty) {
                    bare_reasons.push(slot_reason(slot, "parameter", &spelling));
                }
            }
            FnArg::Receiver(_) => bare_reasons.push("receiver parameter".to_string()),
        }
    }

    let mut return_seam = None;
    let returns = match &sig.output {
        ReturnType::Default => None,
        ReturnType::Type(_, ty) => {
            if matches!(**ty, Type::Tuple(ref tuple) if tuple.elems.is_empty()) {
                None
            } else {
                let spelling = type_spelling(ty);
                if let Some((slot, slot_spelling)) = non_scalar_slot(ty) {
                    bare_reasons.push(slot_reason(slot, "return", &slot_spelling));
                }
                return_seam = seam_for_type(ty);
                Some(spelling)
            }
        }
    };

    let abi = match &sig.abi {
        Some(abi) => abi
            .name
            .as_ref()
            .map(|lit| lit.value())
            .unwrap_or_else(|| "C".to_string()),
        None => String::new(),
    };
    if abi.is_empty() {
        // A Rust-ABI export can sit in the table, but never in a wrapper
        // that promises the guest's calling convention.
        bare_reasons.push("missing extern ABI".to_string());
    }

    let wrapable = bare_reasons.is_empty();
    ExportSignature {
        bare_reasons,
        param_seams,
        return_seam,
        arity,
        returns,
        abi,
        wrapable,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttributeExportKind {
    Func,
    Data,
    DataFromFn,
}

#[derive(Debug, Default)]
struct ParsedExportAttributes {
    status: Option<ExportStatus>,
    export_name: Option<String>,
    dll_names: Vec<String>,
    ordinal: Option<u16>,
    data_export: bool,
    has_any_export_metadata: bool,
}

fn find_duplicate_metadata(
    manifest_dir: &Path,
    file: &File,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut failures = Vec::new();
    let mut warnings = Vec::new();
    let mut manual_status_by_name: BTreeMap<String, BTreeSet<ExportStatus>> = BTreeMap::new();

    for item in &file.items {
        let Item::Impl(item_impl) = item else {
            continue;
        };

        if !is_dll_plugin_impl(item_impl) {
            continue;
        }

        let plugin_name = type_name(&item_impl.self_ty);
        let dll_names = match find_method(item_impl, "dll_names") {
            Some(method) => parse_dll_names(method)?,
            None => {
                failures.push(format!(
                    "{plugin_name}: missing dll_names() method; validator requires literal metadata lists"
                ));
                continue;
            }
        };

        let mut by_name: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
        let manual_exports = parse_exports(find_method(item_impl, "exports"), &plugin_name)?;
        record_entries(
            &mut by_name,
            &mut manual_status_by_name,
            manual_exports,
            "exports",
        );
        let manual_stubs =
            parse_named_structs(find_method(item_impl, "stubs"), "StubExport", &plugin_name)?;
        record_entries(
            &mut by_name,
            &mut manual_status_by_name,
            manual_stubs,
            "stubs",
        );
        let manual_partials = parse_named_structs(
            find_method(item_impl, "partials"),
            "PartialExport",
            &plugin_name,
        )?;
        record_entries(
            &mut by_name,
            &mut manual_status_by_name,
            manual_partials,
            "partials",
        );

        let duplicates: Vec<String> = by_name
            .into_iter()
            .filter_map(|(name, kinds)| {
                if kinds.len() < 2 {
                    return None;
                }
                Some(format!(
                    "  Duplicate metadata for \"{name}\" found in {}",
                    kinds.join(" and "),
                ))
            })
            .collect();

        if !duplicates.is_empty() {
            failures.push(format!(
                "{plugin_name} [{}]:\n{}",
                dll_names.join(", "),
                duplicates.join("\n")
            ));
        }
    }

    let default_dll_names = collect_plugin_dll_names(file)?;
    let (attribute_exports, attribute_failures) =
        parse_attribute_exports(manifest_dir, &default_dll_names)?;
    failures.extend(attribute_failures);

    let mut attr_by_dll_and_name: BTreeMap<(String, String), Vec<(ExportStatus, String)>> =
        BTreeMap::new();
    let mut attr_status_by_name: BTreeMap<String, BTreeSet<ExportStatus>> = BTreeMap::new();

    for export in &attribute_exports {
        attr_status_by_name
            .entry(export.export_name.clone())
            .or_default()
            .insert(export.status);

        for dll_name in &export.dll_names {
            attr_by_dll_and_name
                .entry((dll_name.clone(), export.export_name.clone()))
                .or_default()
                .push((export.status, export.source.clone()));
        }
    }

    failures.extend(duplicate_ordinal_failures(&attribute_exports));

    for ((dll_name, export_name), entries) in attr_by_dll_and_name {
        if entries.len() < 2 {
            continue;
        }
        let statuses = entries
            .iter()
            .map(|(status, _)| status.as_label())
            .collect::<Vec<_>>()
            .join(", ");
        let sources = entries
            .iter()
            .map(|(_, source)| source.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        failures.push(format!(
            "attribute metadata duplicate export name \"{export_name}\" in DLL namespace \"{dll_name}\" (statuses: {statuses}; sources: {sources})"
        ));
    }

    for name in manual_status_by_name
        .keys()
        .chain(attr_status_by_name.keys())
        .collect::<BTreeSet<_>>()
    {
        let manual = manual_status_by_name.get(name).cloned().unwrap_or_default();
        let attributed = attr_status_by_name.get(name).cloned().unwrap_or_default();
        if manual != attributed {
            warnings.push(format!(
                "metadata divergence for export \"{name}\": manual=[{}], attributes=[{}]",
                fmt_status_set(&manual),
                fmt_status_set(&attributed)
            ));
        }
    }

    Ok((failures, warnings))
}

/// Two exports in one DLL namespace cannot declare the same ordinal
/// number: the registry's by-ordinal map would silently keep one of them
/// (issue #21).
fn duplicate_ordinal_failures(exports: &[AttributeExport]) -> Vec<String> {
    let mut by_ordinal: BTreeMap<(String, u16), Vec<(&String, &String)>> = BTreeMap::new();
    for export in exports {
        if let Some(ordinal) = export.ordinal {
            for dll_name in &export.dll_names {
                by_ordinal
                    .entry((dll_name.clone(), ordinal))
                    .or_default()
                    .push((&export.export_name, &export.source));
            }
        }
    }

    by_ordinal
        .into_iter()
        .filter_map(|((dll_name, ordinal), entries)| {
            if entries.len() < 2 {
                return None;
            }
            let exports = entries
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let sources = entries
                .iter()
                .map(|(_, source)| source.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!(
                "attribute metadata duplicate ordinal {ordinal} in DLL namespace \"{dll_name}\" (exports: {exports}; sources: {sources})"
            ))
        })
        .collect()
}

fn record_entries(
    by_name: &mut BTreeMap<String, Vec<&'static str>>,
    statuses_by_name: &mut BTreeMap<String, BTreeSet<ExportStatus>>,
    names: Vec<String>,
    kind: &'static str,
) {
    let status = ExportStatus::from_method_kind(kind);
    for name in names {
        by_name.entry(name.clone()).or_default().push(kind);
        if let Some(status) = status {
            statuses_by_name.entry(name).or_default().insert(status);
        }
    }
}

fn fmt_status_set(set: &BTreeSet<ExportStatus>) -> String {
    if set.is_empty() {
        return "none".to_string();
    }
    set.iter()
        .map(|status| status.as_label())
        .collect::<Vec<_>>()
        .join(",")
}

fn collect_plugin_dll_names(file: &File) -> Result<Vec<String>, String> {
    let mut dll_names = BTreeSet::new();
    for item in &file.items {
        let Item::Impl(item_impl) = item else {
            continue;
        };
        if !is_dll_plugin_impl(item_impl) {
            continue;
        }
        if let Some(method) = find_method(item_impl, "dll_names") {
            for dll_name in parse_dll_names(method)? {
                dll_names.insert(dll_name);
            }
        }
    }

    Ok(dll_names.into_iter().collect())
}

fn parse_attribute_exports(
    manifest_dir: &Path,
    default_dll_names: &[String],
) -> Result<(Vec<AttributeExport>, Vec<String>), String> {
    let mut exports = Vec::new();
    let mut failures = Vec::new();
    let src_dir = manifest_dir.join("src");
    if !src_dir.exists() {
        return Ok((exports, failures));
    }

    for file_path in collect_rs_files(&src_dir)? {
        println!("cargo:rerun-if-changed={}", file_path.display());
        let source = fs::read_to_string(&file_path)
            .map_err(|error| format!("failed to read {}: {error}", file_path.display()))?;
        let parsed = syn::parse_file(&source)
            .map_err(|error| format!("failed to parse {}: {error}", file_path.display()))?;
        let module_prefix = module_prefix_for_file(&src_dir, &file_path)?;

        for item in parsed.items {
            match item {
                Item::Fn(item_fn) => parse_attributed_fn(
                    &file_path,
                    &module_prefix,
                    &item_fn,
                    default_dll_names,
                    &mut exports,
                    &mut failures,
                ),
                Item::Static(item_static) => parse_attributed_static(
                    &file_path,
                    &module_prefix,
                    &item_static,
                    default_dll_names,
                    &mut exports,
                    &mut failures,
                ),
                _ => {}
            }
        }
    }

    Ok((exports, failures))
}

fn module_prefix_for_file(src_dir: &Path, file_path: &Path) -> Result<String, String> {
    let rel_path = file_path.strip_prefix(src_dir).map_err(|error| {
        format!(
            "failed to derive module path for {}: {error}",
            file_path.display()
        )
    })?;

    let mut parts: Vec<String> = rel_path
        .iter()
        .map(|part| part.to_string_lossy().to_string())
        .collect();

    if let Some(last) = parts.last_mut()
        && last.ends_with(".rs")
    {
        *last = last.trim_end_matches(".rs").to_string();
    }

    if parts == ["lib".to_string()] {
        return Ok(String::new());
    }

    if parts.last().is_some_and(|p| p == "mod") {
        parts.pop();
    }

    Ok(parts.join("::"))
}

fn parse_attributed_fn(
    file_path: &Path,
    module_prefix: &str,
    item_fn: &syn::ItemFn,
    default_dll_names: &[String],
    exports: &mut Vec<AttributeExport>,
    failures: &mut Vec<String>,
) {
    let source = format!("{}::{}", file_path.display(), item_fn.sig.ident);
    let attrs = match parse_export_attributes(&item_fn.attrs) {
        Ok(attrs) => attrs,
        Err(error) => {
            failures.push(format!("{source}: {error}"));
            return;
        }
    };

    let has_metadata = attrs.has_any_export_metadata;
    let has_status = attrs.status.is_some();
    if has_metadata && !has_status {
        failures.push(format!(
            "{source}: missing status attribute (expected one of #[implemented], #[partial], #[stubbed])"
        ));
        return;
    }
    if !has_status {
        return;
    }

    if !matches!(item_fn.vis, Visibility::Public(_)) {
        failures.push(format!(
            "{source}: status attributes are only valid on pub exported items"
        ));
        return;
    }

    // Stubs and partials reach the registry by name only: an ordinal on a
    // non-implemented export would be metadata the plugin never uses.
    if attrs.ordinal.is_some() && attrs.status != Some(ExportStatus::Implemented) {
        failures.push(format!(
            "{source}: #[ordinal(...)] is only valid on implemented function exports"
        ));
        return;
    }

    let dll_names = if attrs.dll_names.is_empty() {
        default_dll_names.to_vec()
    } else {
        attrs.dll_names
    };
    if dll_names.is_empty() {
        failures.push(format!(
            "{source}: could not resolve DLL namespace; add #[dll(\"...\")] or keep dll_names() metadata"
        ));
        return;
    }

    let export_name = attrs
        .export_name
        .unwrap_or_else(|| item_fn.sig.ident.to_string());
    let symbol_path = if module_prefix.is_empty() {
        item_fn.sig.ident.to_string()
    } else {
        format!("{module_prefix}::{}", item_fn.sig.ident)
    };

    exports.push(AttributeExport {
        export_name,
        symbol_path,
        kind: if attrs.data_export {
            AttributeExportKind::DataFromFn
        } else {
            AttributeExportKind::Func
        },
        dll_names,
        status: attrs.status.expect("checked above"),
        ordinal: attrs.ordinal,
        signature: Some(export_signature(&item_fn.sig)),
        source,
    });
}

fn parse_attributed_static(
    file_path: &Path,
    module_prefix: &str,
    item_static: &syn::ItemStatic,
    default_dll_names: &[String],
    exports: &mut Vec<AttributeExport>,
    failures: &mut Vec<String>,
) {
    let source = format!("{}::{}", file_path.display(), item_static.ident);
    let attrs = match parse_export_attributes(&item_static.attrs) {
        Ok(attrs) => attrs,
        Err(error) => {
            failures.push(format!("{source}: {error}"));
            return;
        }
    };

    let has_metadata = attrs.has_any_export_metadata;
    let has_status = attrs.status.is_some();
    if has_metadata && !has_status {
        failures.push(format!(
            "{source}: missing status attribute (expected one of #[implemented], #[partial], #[stubbed])"
        ));
        return;
    }
    if !has_status {
        return;
    }

    if attrs.ordinal.is_some() {
        failures.push(format!(
            "{source}: #[ordinal(...)] is only valid on function exports"
        ));
    }

    if !matches!(item_static.vis, Visibility::Public(_)) {
        failures.push(format!(
            "{source}: status attributes are only valid on pub exported items"
        ));
        return;
    }

    let dll_names = if attrs.dll_names.is_empty() {
        default_dll_names.to_vec()
    } else {
        attrs.dll_names
    };
    if dll_names.is_empty() {
        failures.push(format!(
            "{source}: could not resolve DLL namespace; add #[dll(\"...\")] or keep dll_names() metadata"
        ));
        return;
    }

    let export_name = attrs
        .export_name
        .unwrap_or_else(|| item_static.ident.to_string());
    let symbol_path = if module_prefix.is_empty() {
        item_static.ident.to_string()
    } else {
        format!("{module_prefix}::{}", item_static.ident)
    };

    exports.push(AttributeExport {
        export_name,
        symbol_path,
        kind: AttributeExportKind::Data,
        dll_names,
        ordinal: None,
        status: attrs.status.expect("checked above"),
        signature: None,
        source,
    });
}

fn collect_rs_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|error| format!("failed to read {}: {error}", dir.display()))?
    {
        let entry =
            entry.map_err(|error| format!("failed to iterate {}: {error}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            files.extend(collect_rs_files(&path)?);
            continue;
        }
        if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn parse_export_attributes(attrs: &[Attribute]) -> Result<ParsedExportAttributes, String> {
    let mut parsed = ParsedExportAttributes::default();

    for attr in attrs {
        let attr_name = attr
            .path()
            .segments
            .last()
            .map(|segment| segment.ident.to_string());

        if attr_name.as_deref() == Some("implemented") {
            parsed.has_any_export_metadata = true;
            set_status(&mut parsed, ExportStatus::Implemented)?;
            continue;
        }
        if attr_name.as_deref() == Some("partial") {
            parsed.has_any_export_metadata = true;
            set_status(&mut parsed, ExportStatus::Partial)?;
            continue;
        }
        if attr_name.as_deref() == Some("stubbed") {
            parsed.has_any_export_metadata = true;
            set_status(&mut parsed, ExportStatus::Stubbed)?;
            continue;
        }
        if attr_name.as_deref() == Some("dll") {
            parsed.has_any_export_metadata = true;
            let dll_name = attr
                .parse_args::<syn::LitStr>()
                .map_err(|error| format!("invalid #[dll(...)] attribute: {error}"))?
                .value();
            parsed.dll_names.push(dll_name);
            continue;
        }
        if attr_name.as_deref() == Some("ordinal") {
            parsed.has_any_export_metadata = true;
            let ordinal = attr
                .parse_args::<syn::LitInt>()
                .map_err(|error| format!("invalid #[ordinal(...)] attribute: {error}"))?
                .base10_parse::<u16>()
                .map_err(|error| format!("invalid #[ordinal(...)] value: {error}"))?;
            if parsed.ordinal.replace(ordinal).is_some() {
                return Err("duplicate #[ordinal(...)] attribute".to_string());
            }
            continue;
        }
        if attr_name.as_deref() == Some("data_export") {
            parsed.has_any_export_metadata = true;
            if parsed.data_export {
                return Err("duplicate #[data_export] attribute".to_string());
            }
            parsed.data_export = true;
            continue;
        }
        if attr_name.as_deref() == Some("export_name") {
            parsed.has_any_export_metadata = true;
            let Meta::NameValue(name_value) = &attr.meta else {
                return Err("invalid #[export_name = \"...\"] attribute".to_string());
            };
            let Expr::Lit(ExprLit {
                lit: Lit::Str(export_name),
                ..
            }) = &name_value.value
            else {
                return Err("invalid #[export_name = \"...\"] attribute".to_string());
            };
            if parsed.export_name.replace(export_name.value()).is_some() {
                return Err("duplicate #[export_name = \"...\"] attribute".to_string());
            }
        }
    }

    Ok(parsed)
}

fn set_status(parsed: &mut ParsedExportAttributes, status: ExportStatus) -> Result<(), String> {
    if let Some(previous) = parsed.status
        && previous != status
    {
        return Err(format!(
            "multiple status attributes are not allowed: {} and {}",
            previous.as_label(),
            status.as_label()
        ));
    }
    parsed.status = Some(status);
    Ok(())
}

fn is_dll_plugin_impl(item_impl: &ItemImpl) -> bool {
    let Some((path, _)) = &item_impl.trait_ else {
        return false;
    };
    path.segments
        .last()
        .is_some_and(|segment| segment.ident == "DllPlugin")
}

fn find_method<'a>(item_impl: &'a ItemImpl, name: &str) -> Option<&'a ImplItemFn> {
    item_impl.items.iter().find_map(|item| {
        let ImplItem::Fn(method) = item else {
            return None;
        };
        (method.sig.ident == name).then_some(method)
    })
}

fn type_name(ty: &Type) -> String {
    match ty {
        Type::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
            .unwrap_or_else(|| "<unknown>".to_string()),
        _ => "<unknown>".to_string(),
    }
}

fn parse_dll_names(method: &ImplItemFn) -> Result<Vec<String>, String> {
    let expr = tail_expr(method)
        .ok_or_else(|| format!("{}(): expected a tail expression", method.sig.ident))?;
    let Expr::Reference(ExprReference { expr, .. }) = expr else {
        return Err(format!(
            "{}(): expected a literal slice reference",
            method.sig.ident
        ));
    };
    let Expr::Array(ExprArray { elems, .. }) = expr.as_ref() else {
        return Err(format!(
            "{}(): expected a literal string slice",
            method.sig.ident
        ));
    };

    elems
        .iter()
        .map(parse_string_literal)
        .collect::<Result<Vec<_>, _>>()
}

fn parse_exports(method: Option<&ImplItemFn>, plugin_name: &str) -> Result<Vec<String>, String> {
    let Some(method) = method else {
        return Err(format!("{plugin_name}: missing exports() method"));
    };

    let entries = parse_vec_expr(method, "exports")?;
    let mut names = Vec::new();

    for entry in entries {
        let Expr::Call(ExprCall { func, args, .. }) = entry else {
            return Err(format!(
                "{plugin_name}: exports() entries must be Export::* calls"
            ));
        };

        let Expr::Path(path) = func.as_ref() else {
            return Err(format!(
                "{plugin_name}: exports() entries must call Export::*"
            ));
        };

        let Some(kind) = path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
        else {
            return Err(format!("{plugin_name}: could not read export kind"));
        };

        match kind.as_str() {
            "Func" | "Data" => {
                let Some(first_arg) = args.first() else {
                    return Err(format!("{plugin_name}: {kind} export is missing its name"));
                };
                names.push(parse_string_literal(first_arg)?);
            }
            "Ordinal" => {}
            _ => {
                return Err(format!(
                    "{plugin_name}: unsupported export entry kind `{kind}` in exports()"
                ));
            }
        }
    }

    Ok(names)
}

fn parse_named_structs(
    method: Option<&ImplItemFn>,
    expected_struct: &str,
    plugin_name: &str,
) -> Result<Vec<String>, String> {
    let Some(method) = method else {
        return Ok(Vec::new());
    };

    let entries = parse_vec_expr(method, expected_struct)?;
    let mut names = Vec::new();

    for entry in entries {
        let Expr::Struct(ExprStruct { path, fields, .. }) = entry else {
            return Err(format!(
                "{plugin_name}: {}() entries must be {expected_struct} structs",
                method.sig.ident
            ));
        };

        let Some(struct_name) = path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
        else {
            return Err(format!(
                "{plugin_name}: could not read struct name in {}()",
                method.sig.ident
            ));
        };
        if struct_name != expected_struct {
            return Err(format!(
                "{plugin_name}: {}() entries must be {expected_struct}, found {struct_name}",
                method.sig.ident
            ));
        }

        let Some(name_field) = fields
            .iter()
            .find(|field| matches!(&field.member, syn::Member::Named(ident) if ident == "name"))
        else {
            return Err(format!(
                "{plugin_name}: {expected_struct} is missing a name field"
            ));
        };
        names.push(parse_string_literal(&name_field.expr)?);
    }

    Ok(names)
}

fn parse_vec_expr(method: &ImplItemFn, context: &str) -> Result<Vec<Expr>, String> {
    let expr = tail_expr(method)
        .ok_or_else(|| format!("{}(): expected a vec![] tail expression", method.sig.ident))?;
    let Expr::Macro(ExprMacro { mac, .. }) = expr else {
        return Err(format!("{}(): expected vec![]", method.sig.ident));
    };

    if !mac.path.is_ident("vec") {
        return Err(format!("{}(): expected vec![]", method.sig.ident));
    }

    let array_source = format!("[{}]", mac.tokens);
    let array = syn::parse_str::<ExprArray>(&array_source).map_err(|error| {
        format!(
            "{}(): failed to parse {context} metadata vector literal: {error}",
            method.sig.ident
        )
    })?;

    Ok(array.elems.into_iter().collect())
}

fn tail_expr(method: &ImplItemFn) -> Option<&Expr> {
    method.block.stmts.last().and_then(|stmt| match stmt {
        syn::Stmt::Expr(expr, _) => Some(expr),
        _ => None,
    })
}

fn parse_string_literal(expr: &Expr) -> Result<String, String> {
    let Expr::Lit(ExprLit {
        lit: Lit::Str(lit), ..
    }) = expr
    else {
        return Err("expected a string literal".to_string());
    };
    Ok(lit.value())
}

/// The `recorded_export!` call that registers the recording wrapper for a
/// wrapable export (issues #34 and #35). The wrapper declares one scalar
/// slot per parameter, named `arg0..argN` here, so the arity lands in the
/// shape. The export's own maturity tag rides along, naming the API the
/// guest called: `implemented`, `partial`, or `stubbed`.
fn recorded_registration(export: &AttributeExport, signature: &ExportSignature) -> String {
    let dll = export.dll_names.first().cloned().unwrap_or_default();
    let args: Vec<String> = (0..signature.arity)
        .map(|index| format!("arg{index}"))
        .collect();
    // A signature with a named seam crosses the recording wrapper (issue
    // #39): the parameter expressions carry each slot into the real
    // parameter — a vocabulary entry builds through its `from_raw` seam (or
    // the `pub` field), spelled through the vocabulary path so the
    // generated file resolves it — and the return marker tells the wrapper
    // how to widen the answer before the slot type carries it. The marker
    // is a literal token, not an expression: only the wrapper body names
    // `retval`, so the generated text stays hygienic. The guest's calling
    // convention rides the same arity-sized slot list, so one slot per
    // parameter either way.
    let crosses_named_seam =
        signature.return_seam.is_some() || signature.param_seams.iter().any(Option::is_some);
    let shape = if crosses_named_seam {
        let params: Vec<String> = args
            .iter()
            .enumerate()
            .map(|(index, arg)| match signature.param_seams[index] {
                Some(entry) if entry.pub_field => {
                    format!("{}({arg} as _)", entry.path)
                }
                Some(entry) => {
                    format!("{}::from_raw({arg} as _)", entry.path)
                }
                None => format!("{arg} as _"),
            })
            .collect();
        if signature.returns.is_some() {
            let marker = if signature.return_seam.is_some() {
                "as_raw_ret()"
            } else {
                "widened_ret()"
            };
            format!("seam({}), {marker}", params.join(", "))
        } else {
            format!("seam_void({})", params.join(", "))
        }
    } else if signature.returns.is_some() {
        // The wrapper widens the return to a u64 slot, or reports void when
        // the export has no return.
        "scalar".to_string()
    } else {
        "void".to_string()
    };
    let tail = if args.is_empty() {
        String::new()
    } else {
        format!(", {}", args.join(", "))
    };
    format!(
        "rine_dlls::recorded_export!(\"{dll}\", \"{}\", \"{}\", {shape}, \"{}\", {}{tail})",
        export.export_name,
        export.status.as_label(),
        signature.abi,
        export.symbol_path
    )
}

/// The full list codegen reports as a build warning: one line per function
/// export left bare because its classification keeps it out of a recording
/// wrapper (issue #37). The line names the DLL, the export, its maturity
/// lane and the classification reasons, and the list sorts by DLL then
/// export name so a maintainer reads the same report every build.
fn unwrapped_reports(exports: &[AttributeExport]) -> Vec<String> {
    let mut reports = Vec::new();
    for export in exports {
        let Some(signature) = export.signature.as_ref() else {
            continue;
        };
        if signature.wrapable {
            continue;
        }
        // The report names the same DLL the generated table cites for the
        // entry, the first name `recorded_registration` also registers the
        // wrapper under.
        let dll = export.dll_names.first().cloned().unwrap_or_default();
        let reasons = signature.bare_reasons.join(", ");
        reports.push(format!(
            "{dll} {} ({}): {reasons}",
            export.export_name,
            export.status.as_label()
        ));
    }
    reports.sort();
    reports
}

/// The snake-case binding that a shared wrapper gets ahead of the table, so
/// the generated table passes clippy's name lints as it stands.
fn wrapper_binding(export_name: &str) -> String {
    let mut binding = String::from("__recorded_");
    let mut previous_was_lowercase = false;
    for ch in export_name.chars() {
        if ch.is_ascii_uppercase() {
            if previous_was_lowercase {
                binding.push('_');
            }
            for lower in ch.to_lowercase() {
                binding.push(lower);
            }
            previous_was_lowercase = false;
        } else if ch.is_alphanumeric() {
            binding.push(ch);
            previous_was_lowercase = ch.is_lowercase();
        } else {
            binding.push('_');
            previous_was_lowercase = false;
        }
    }
    binding
}

/// Generate Rust expression snippets for trait method bodies from collected attributes.
fn generate_trait_methods(exports: &[AttributeExport]) -> (String, String, String) {
    // A recording wrapper shared by a named and an ordinal entry binds ahead
    // of the table, so both entries cite one function pointer.
    let mut wrapper_binds = String::new();
    let mut exports_expr = String::from("vec![\n");
    let mut stubs_expr = String::from("vec![\n");
    let mut partials_expr = String::from("vec![\n");

    // Collect by status
    let mut implemented: Vec<_> = exports
        .iter()
        .filter(|e| e.status == ExportStatus::Implemented)
        .collect();
    let mut partials: Vec<_> = exports
        .iter()
        .filter(|e| e.status == ExportStatus::Partial)
        .collect();
    let mut stubs: Vec<_> = exports
        .iter()
        .filter(|e| e.status == ExportStatus::Stubbed)
        .collect();

    // Sort by name for consistency
    implemented.sort_by(|a, b| a.export_name.cmp(&b.export_name));
    partials.sort_by(|a, b| a.export_name.cmp(&b.export_name));
    stubs.sort_by(|a, b| a.export_name.cmp(&b.export_name));

    for export in &implemented {
        match export.kind {
            AttributeExportKind::Func => {
                // A wrapable implemented export registers a recording
                // wrapper in place of the bare function (issue #34): the
                // guest's call through the IAT crosses the wrapper and
                // lands one ApiCall event on the dev socket.
                if let Some(signature) = export.signature.as_ref().filter(|s| s.wrapable) {
                    let registration = recorded_registration(export, signature);
                    if let Some(ordinal) = export.ordinal {
                        // A named lookup and an ordinal lookup answer the
                        // same address, so a guest comparing the pointers
                        // from `GetProcAddress` (issue #21) sees one
                        // function: the wrapper is bound ahead of the
                        // table and both entries cite the same pointer.
                        let binding = wrapper_binding(&export.export_name);
                        wrapper_binds.push_str(&format!("let {binding} = {registration};\n"));
                        exports_expr.push_str(&format!(
                            "    rine_dlls::Export::Func(\"{}\", {binding}),\n",
                            export.export_name
                        ));
                        exports_expr.push_str(&format!(
                            "    rine_dlls::Export::Ordinal({ordinal}, {binding}),\n"
                        ));
                    } else {
                        exports_expr.push_str(&format!(
                            "    rine_dlls::Export::Func(\"{}\", {registration}),\n",
                            export.export_name
                        ));
                    }
                    continue;
                }
                exports_expr.push_str(&format!(
                    "    rine_dlls::Export::Func(\"{}\", as_win_api!({})),\n",
                    export.export_name, export.symbol_path
                ));
                if let Some(ordinal) = export.ordinal {
                    // The declared ordinal lands in the table as a second,
                    // ordinal-keyed entry for the same function (issue #21):
                    // the registry's ordinal lookup consumes it.
                    exports_expr.push_str(&format!(
                        "    rine_dlls::Export::Ordinal({}, as_win_api!({})),\n",
                        ordinal, export.symbol_path
                    ));
                }
            }
            AttributeExportKind::Data => {
                exports_expr.push_str(&format!(
                    "    rine_dlls::Export::Data(\"{}\", core::ptr::addr_of!({}) as *const ()),\n",
                    export.export_name, export.symbol_path
                ));
            }
            AttributeExportKind::DataFromFn => {
                exports_expr.push_str(&format!(
                    "    rine_dlls::Export::Data(\"{}\", unsafe {{ {}() as *const () }}),\n",
                    export.export_name, export.symbol_path
                ));
            }
        }
    }
    exports_expr.push(']');

    for export in &stubs {
        // A wrapable stubbed export registers a recording wrapper beside
        // its implemented siblings (issue #35): the ApiCall event carries
        // the `stubbed` maturity tag, so a failing run names the stubbed
        // API the guest touched.
        if export.kind == AttributeExportKind::Func
            && let Some(signature) = export.signature.as_ref().filter(|s| s.wrapable)
        {
            let registration = recorded_registration(export, signature);
            stubs_expr.push_str(&format!(
                "    rine_dlls::StubExport {{ name: \"{}\", func: {registration} }},\n",
                export.export_name
            ));
            continue;
        }
        stubs_expr.push_str(&format!(
            "    rine_dlls::StubExport {{ name: \"{}\", func: as_win_api!({}) }},\n",
            export.export_name, export.symbol_path
        ));
    }
    stubs_expr.push(']');

    for export in &partials {
        // The partial lane mirrors the stub lane: the wrapper's maturity
        // tag is `partial`, naming the API the guest called (issue #35).
        if export.kind == AttributeExportKind::Func
            && let Some(signature) = export.signature.as_ref().filter(|s| s.wrapable)
        {
            let registration = recorded_registration(export, signature);
            partials_expr.push_str(&format!(
                "    rine_dlls::PartialExport {{ name: \"{}\", func: {registration} }},\n",
                export.export_name
            ));
            continue;
        }
        partials_expr.push_str(&format!(
            "    rine_dlls::PartialExport {{ name: \"{}\", func: as_win_api!({}) }},\n",
            export.export_name, export.symbol_path
        ));
    }
    partials_expr.push(']');

    (
        // The plugin `include!`es this as one expression, so a bound wrapper
        // turns the table into a block expression with the binding first.
        if wrapper_binds.is_empty() {
            exports_expr
        } else {
            format!("{{\n{wrapper_binds}{exports_expr}\n}}")
        },
        stubs_expr,
        partials_expr,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        AttributeExport, AttributeExportKind, ExportStatus, duplicate_ordinal_failures,
        generate_trait_methods, parse_attributed_fn, parse_export_attributes, seam_vocab,
        unwrapped_reports,
    };

    #[test]
    fn parses_status_and_export_name() {
        let attrs = vec![
            syn::parse_quote!(#[implemented]),
            syn::parse_quote!(#[export_name = "printf"]),
            syn::parse_quote!(#[dll("msvcrt.dll")]),
            syn::parse_quote!(#[ordinal(12)]),
        ];

        let parsed = parse_export_attributes(&attrs).expect("attributes should parse");
        assert_eq!(parsed.status, Some(ExportStatus::Implemented));
        assert_eq!(parsed.export_name.as_deref(), Some("printf"));
        assert_eq!(parsed.dll_names, vec!["msvcrt.dll"]);
        assert_eq!(parsed.ordinal, Some(12));
    }

    #[test]
    fn ordinal_attribute_emits_an_ordinal_export() {
        // A declared ordinal becomes an Export::Ordinal entry in the
        // generated table, beside the named entry for the same function,
        // so the registry answers ordinal lookups too (issue #21).
        let item_fn = syn::parse_quote! {
            #[implemented]
            #[ordinal(12)]
            pub fn ordinal_six() {}
        };
        let mut exports = Vec::new();
        let mut failures = Vec::new();
        parse_attributed_fn(
            std::path::Path::new("src/lib.rs"),
            "",
            &item_fn,
            &["test.dll".to_string()],
            &mut exports,
            &mut failures,
        );
        assert!(
            failures.is_empty(),
            "attribute should validate: {failures:?}"
        );
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].ordinal, Some(12));

        let (exports_expr, stubs_expr, partials_expr) = generate_trait_methods(&exports);
        assert_eq!(stubs_expr.matches("StubExport").count(), 0);
        assert_eq!(partials_expr.matches("PartialExport").count(), 0);
        assert!(
            exports_expr
                .contains("rine_dlls::Export::Func(\"ordinal_six\", as_win_api!(ordinal_six))"),
            "named entry stays: {exports_expr}"
        );
        assert!(
            exports_expr.contains("rine_dlls::Export::Ordinal(12, as_win_api!(ordinal_six))"),
            "ordinal entry emitted: {exports_expr}"
        );
    }

    #[test]
    fn ordinal_without_an_implemented_function_is_rejected() {
        // An ordinal on a stub or partial export has nowhere to land:
        // stubs and partials reach the registry by name only.
        let item_fn = syn::parse_quote! {
            #[partial]
            #[ordinal(12)]
            pub fn partial_one() {}
        };
        let mut exports = Vec::new();
        let mut failures = Vec::new();
        parse_attributed_fn(
            std::path::Path::new("src/lib.rs"),
            "",
            &item_fn,
            &["test.dll".to_string()],
            &mut exports,
            &mut failures,
        );
        assert!(
            failures
                .iter()
                .any(|failure| failure.contains("#[ordinal(...)] is only valid on implemented")),
            "ordinal on a partial fails: {failures:?}"
        );
        assert!(exports.is_empty());
    }

    #[test]
    fn rejects_duplicate_ordinal_number() {
        // The registry's by-ordinal map keys one number to one function: a
        // second export declaring the same number in the same DLL namespace
        // would be silently ignored, so codegen rejects it instead.
        let exports = [
            attribute_export("GetCurrentProcessId", 61, "src/process.rs"),
            attribute_export("GetCurrentThreadId", 61, "src/thread.rs"),
            attribute_export("GetComputerName", 42, "src/computer.rs"),
        ];
        let failures = duplicate_ordinal_failures(&exports);
        assert_eq!(failures.len(), 1);
        assert!(
            failures[0].contains("duplicate ordinal 61"),
            "the 61 collision is reported: {failures:?}"
        );
    }

    fn attribute_export(name: &str, ordinal: u16, source: &str) -> AttributeExport {
        AttributeExport {
            export_name: name.to_string(),
            symbol_path: format!("process::{name}"),
            kind: AttributeExportKind::Func,
            dll_names: vec!["kernel32.dll".to_string()],
            status: ExportStatus::Implemented,
            ordinal: Some(ordinal),
            signature: None,
            source: source.to_string(),
        }
    }

    fn parse_fn(item_fn: &syn::ItemFn) -> (Vec<AttributeExport>, Vec<String>) {
        let mut exports = Vec::new();
        let mut failures = Vec::new();
        parse_attributed_fn(
            std::path::Path::new("src/lib.rs"),
            "",
            item_fn,
            &["test.dll".to_string()],
            &mut exports,
            &mut failures,
        );
        (exports, failures)
    }

    #[test]
    fn scalar_params_land_a_recording_registration() {
        // Issue #34: an implemented export whose parameters and return are
        // plain scalars registers a recording wrapper in place of the bare
        // function, and the arity lands in the wrapper's slot list.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn GetSystemMetrics(n_index: i32) -> i32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(
            failures.is_empty(),
            "attribute should validate: {failures:?}"
        );
        let signature = exports[0]
            .signature
            .as_ref()
            .expect("a function export keeps its signature");
        assert_eq!(signature.arity, 1);
        assert_eq!(signature.returns.as_deref(), Some("i32"));
        assert_eq!(signature.abi, "win64");
        assert!(signature.wrapable, "plain scalars wrap: {signature:?}");

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::Export::Func(\"GetSystemMetrics\", \
                 rine_dlls::recorded_export!(\"test.dll\", \"GetSystemMetrics\", \
                 \"implemented\", scalar, \"win64\", GetSystemMetrics, arg0))"
            ),
            "recording registration emitted: {exports_expr}"
        );
    }

    #[test]
    fn void_and_pointer_slots_keep_the_arity_shape() {
        // Void exports report void to the wrapper; pointer parameters count
        // as scalar slots and the wrapper names one slot per parameter.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn str_args(a: *const u8, b: *mut u8) {}
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert_eq!(signature.arity, 2);
        assert!(signature.wrapable, "pointers wrap: {signature:?}");

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::recorded_export!(\"test.dll\", \"str_args\", \"implemented\", void, \
                 \"win64\", str_args, arg0, arg1)"
            ),
            "arity lands in the shape: {exports_expr}"
        );
    }

    #[test]
    fn wrapable_ordinal_exports_share_one_wrapper() {
        // A guest that compares the pointers from a named `GetProcAddress`
        // and an ordinal lookup (issue #21) must see one address, so the
        // named and the ordinal entry both cite a single bound wrapper.
        let item_fn = syn::parse_quote! {
            #[implemented]
            #[ordinal(61)]
            pub unsafe extern "win64" fn GetCurrentProcessId() -> u32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            exports[0].signature.as_ref().expect("signature").wrapable,
            "a scalar return wraps"
        );

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "let __recorded_get_current_process_id = \
                 rine_dlls::recorded_export!(\"test.dll\", \"GetCurrentProcessId\", \
                 \"implemented\", scalar, \"win64\", GetCurrentProcessId);"
            ),
            "the wrapper binds ahead of the table: {exports_expr}"
        );
        assert!(
            exports_expr.contains(
                "rine_dlls::Export::Func(\"GetCurrentProcessId\", __recorded_get_current_process_id)"
            ),
            "the named entry cites the bound wrapper: {exports_expr}"
        );
        assert!(
            exports_expr
                .contains("rine_dlls::Export::Ordinal(61, __recorded_get_current_process_id)"),
            "the ordinal entry cites the same pointer: {exports_expr}"
        );
    }

    // Issue #37: exports whose parameters or return values are not plain
    // scalars — float-class, by-value struct parameters, variadic
    // signatures — keep their bare registration and never get recorded,
    // and codegen reports the full list it left unwrapped.
    #[test]
    fn float_class_exports_stay_bare_and_reported() {
        // msvcrt's `sqrt(f64) -> f64` is the real example: a wrapper
        // guessing an integer ABI for the float register would corrupt the
        // call, so the classifier flags both the parameter and the return.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn sqrt(x: f64) -> f64 {
                x
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0]
            .signature
            .as_ref()
            .expect("a function export keeps its signature");
        assert!(
            !signature.wrapable,
            "a float export stays bare: {signature:?}"
        );
        assert_eq!(
            signature.bare_reasons,
            vec![
                "float-class parameter `f64`".to_string(),
                "float-class return `f64`".to_string(),
            ]
        );

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains("as_win_api!(sqrt)"),
            "the bare registration stands: {exports_expr}"
        );

        let reports = unwrapped_reports(&exports);
        assert_eq!(
            reports,
            vec![
                "test.dll sqrt (implemented): \
                  float-class parameter `f64`, float-class return `f64`"
                    .to_string()
            ]
        );
    }

    #[test]
    fn variadic_exports_stay_bare_and_reported() {
        // A variadic signature has no fixed argument list for a wrapper to
        // mirror, so codegen keeps the bare entry and names the export in
        // the report.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn printf(fmt: *const u8, ...) -> i32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0]
            .signature
            .as_ref()
            .expect("a function export keeps its signature");
        assert!(
            !signature.wrapable,
            "variadic exports stay bare: {signature:?}"
        );
        assert_eq!(
            signature.bare_reasons,
            vec!["variadic signature".to_string()]
        );

        let reports = unwrapped_reports(&exports);
        assert_eq!(
            reports,
            vec!["test.dll printf (implemented): variadic signature".to_string()]
        );
    }

    #[test]
    fn by_value_struct_params_report_their_spelling() {
        // A by-value struct parameter crosses no scalar slot, and the
        // classifier names the spelling the report carries.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn poly(point: POINT) -> u32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0]
            .signature
            .as_ref()
            .expect("a function export keeps its signature");
        assert!(
            !signature.wrapable,
            "a struct export stays bare: {signature:?}"
        );
        assert_eq!(
            signature.bare_reasons,
            vec!["by-value struct parameter `POINT`".to_string()]
        );
    }

    #[test]
    fn reported_list_names_every_bare_registration() {
        // The full list the oracle maintainer reads covers every function
        // export left unwrapped, and nothing that crossed a wrapper: one
        // sorted line per export, naming DLL, export, maturity and reason.
        let mut exports = Vec::new();
        for item_fn in [
            syn::parse_quote! {
                #[implemented]
                #[dll("msvcrt.dll")]
                pub unsafe extern "win64" fn sqrt(x: f64) -> f64 {
                    x
                }
            },
            syn::parse_quote! {
                #[implemented]
                #[dll("user32.dll")]
                pub unsafe extern "win64" fn Poly(point: POINT) -> u32 {
                    0
                }
            },
            syn::parse_quote! {
                #[stubbed]
                #[dll("kernel32.dll")]
                pub unsafe extern "win64" fn printf(fmt: *const u8, ...) -> i32 {
                    0
                }
            },
            // A plain-scalar export crosses the recording wrapper and never
            // reaches the report at all.
            syn::parse_quote! {
                #[implemented]
                pub unsafe extern "win64" fn GetSystemMetrics(n_index: i32) -> i32 {
                    0
                }
            },
        ] {
            let (mut parsed, failures) = parse_fn(&item_fn);
            assert!(failures.is_empty(), "{failures:?}");
            exports.append(&mut parsed);
        }

        let reports = unwrapped_reports(&exports);
        assert_eq!(
            reports,
            vec![
                "kernel32.dll printf (stubbed): variadic signature".to_string(),
                "msvcrt.dll sqrt (implemented): \
                 float-class parameter `f64`, float-class return `f64`"
                    .to_string(),
                "user32.dll Poly (implemented): by-value struct parameter `POINT`".to_string(),
            ]
        );
    }

    #[test]
    fn vocabulary_entries_carry_their_raw_seam() {
        // Each vocabulary entry knows its raw slot type and its rine-types
        // path, and `BOOL` builds through its `pub` field rather than a
        // `from_raw` seam.
        let entry = seam_vocab("BOOL").expect("BOOL sits in the vocabulary");
        assert_eq!(entry.raw, "i32");
        assert_eq!(entry.path, "rine_types::errors::BOOL");
        assert!(entry.pub_field, "BOOL crosses through its `pub` field");
        let entry = seam_vocab("HANDLE").expect("HANDLE sits in the vocabulary");
        assert_eq!(entry.raw, "isize");
        assert_eq!(entry.path, "rine_types::handles::HANDLE");
        assert_eq!(seam_vocab("HWND").expect("HWND").raw, "usize");
        assert!(
            seam_vocab("POINT").is_none(),
            "a spelling the vocabulary does not know stays bare"
        );
    }

    #[test]
    fn locale_and_time_spellings_cross_their_seams() {
        // Issue #41: the locale spellings are `pub`-field newtypes the
        // wrapper builds like `BOOL`, and `LPSYSTEMTIME` carries the
        // `from_raw` seam the string pointers carry.
        let entry = seam_vocab("LCID").expect("LCID sits in the vocabulary");
        assert_eq!(entry.raw, "u32");
        assert_eq!(entry.path, "rine_types::locale::LCID");
        assert!(entry.pub_field, "LCID crosses through its `pub` field");
        let entry = seam_vocab("LCTYPE").expect("LCTYPE sits in the vocabulary");
        assert_eq!(entry.raw, "u32");
        assert_eq!(entry.path, "rine_types::locale::LCTYPE");
        assert!(entry.pub_field, "LCTYPE crosses through its `pub` field");
        let entry = seam_vocab("LPSYSTEMTIME").expect("LPSYSTEMTIME sits in the vocabulary");
        assert_eq!(entry.raw, "*mut SYSTEMTIME");
        assert_eq!(entry.path, "rine_types::date_time::LPSYSTEMTIME");
        assert!(
            !entry.pub_field,
            "LPSYSTEMTIME crosses through its `from_raw` seam"
        );

        let item_fn = syn::parse_quote! {
            #[stubbed]
            pub unsafe extern "win64" fn GetDateFormatA(
                lcid: LCID,
                date_type: LCTYPE,
            ) -> i32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert!(signature.wrapable, "locale seams cross the wrapper");
        let (_, stubs_expr, _) = generate_trait_methods(&exports);
        assert!(
            stubs_expr.contains(
                "recorded_export!(\"test.dll\", \"GetDateFormatA\", \"stubbed\", \
                 seam(rine_types::locale::LCID(arg0 as _), \
                 rine_types::locale::LCTYPE(arg1 as _)), widened_ret(),"
            ),
            "the wrapper carries the pub-field constructions: {stubs_expr}"
        );
    }

    #[test]
    fn module_path_spellings_travel_scalar_slots() {
        // Issue #41: `scalar_type_name` answers a module path with its full
        // spelling, so `exit(core::ffi::c_int)` and the callback-pointer
        // `common::DLGPROC` travel a scalar slot as their aliases are.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn exit(code: core::ffi::c_int) {}
        };
        let partial = syn::parse_quote! {
            #[partial]
            pub unsafe extern "win64" fn CreateDialogParamA(
                parent: HWND,
                template: LPCSTR,
                dialog_proc: common::DLGPROC,
                init_arg: LPARAM,
            ) -> HWND {
                parent
            }
        };
        let (mut exports, mut failures) = parse_fn(&item_fn);
        let (mut partial_exports, partial_failures) = parse_fn(&partial);
        failures.extend(partial_failures);
        exports.append(&mut partial_exports);
        assert!(failures.is_empty(), "{failures:?}");
        for export in &exports {
            let signature = export.signature.as_ref().expect("signature");
            assert!(
                signature.wrapable,
                "{:?} crosses the wrapper",
                export.export_name
            );
        }
        let (exports_expr, _, partials_expr) = generate_trait_methods(&exports);
        assert!(
            !exports_expr.contains("as_win_api!(exit)"),
            "the scalar slot leaves no bare exit registration: {exports_expr}"
        );
        assert!(
            partials_expr.contains("CreateDialogParamA")
                && !partials_expr.contains("as_win_api!(CreateDialogParamA)"),
            "the callback pointer crosses without a seam: {partials_expr}"
        );
    }

    #[test]
    fn a_never_returning_export_names_its_diverging_return() {
        // Issue #41: a wrapper cannot build an answer for `-> !`, and the
        // report used to spell that return nothing at all.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn ExitProcess(exit_code: u32) -> ! {
                loop {}
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert!(!signature.wrapable, "a diverging return stays bare");
        assert_eq!(
            signature.bare_reasons,
            vec!["diverging return `!`".to_string()]
        );
    }

    #[test]
    fn seam_params_cross_and_struct_params_stay_bare() {
        // The #34 pin flipped by issue #39: HANDLE sits in the seam
        // vocabulary now, so WaitForSingleObject crosses the recording
        // registration with its parameter built from the slot.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn WaitForSingleObject(
                handle: HANDLE,
                timeout_ms: u32,
            ) -> u32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert_eq!(signature.arity, 2);
        assert!(
            signature.wrapable,
            "a vocabulary seam crosses the wrapper: {signature:?}"
        );
        assert_eq!(signature.param_seams, vec![seam_vocab("HANDLE"), None]);
        assert_eq!(signature.return_seam, None);

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::recorded_export!(\"test.dll\", \"WaitForSingleObject\", \
                 \"implemented\", seam(rine_types::handles::HANDLE::from_raw(arg0 as _), \
                 arg1 as _), widened_ret(), \"win64\", WaitForSingleObject, arg0, arg1)"
            ),
            "the wrapper carries the vocabulary conversion: {exports_expr}"
        );

        // A struct spelling the vocabulary does not know still keeps the
        // bare registration.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn poly(point: POINT) -> u32 {
                0
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            !exports[0].signature.as_ref().expect("signature").wrapable,
            "an unknown spelling keeps the bare entry"
        );
        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains("as_win_api!(poly)"),
            "bare entry kept: {exports_expr}"
        );
    }

    #[test]
    fn seam_returns_widen_through_the_as_raw_marker() {
        // The wrapper widens a seam-typed return through `as_raw` before
        // the slot type carries it: one slot in, built by `from_raw`,
        // and the widened answer out. The marker is a literal token, so
        // the generated text never names the wrapper's own bindings.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn _lclose(hfile: HFILE) -> HFILE {
                HFILE::NULL
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert_eq!(signature.return_seam, seam_vocab("HFILE"));

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::recorded_export!(\"test.dll\", \"_lclose\", \
                 \"implemented\", seam(rine_types::handles::HFILE::from_raw(arg0 as _)), \
                 as_raw_ret(), \"win64\", _lclose, arg0)"
            ),
            "the as_raw marker lands in the shape: {exports_expr}"
        );
    }

    #[test]
    fn bool_crosses_through_its_pub_field() {
        // The vocabulary entry for BOOL builds from the slot through the
        // `pub` field, and widens a BOOL return through the `as_raw` seam
        // the rine-types BOOL carries beside the handle seams.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn keep(flag: BOOL) -> BOOL {
                BOOL::FALSE
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::recorded_export!(\"test.dll\", \"keep\", \
                 \"implemented\", seam(rine_types::errors::BOOL(arg0 as _)), \
                 as_raw_ret(), \"win64\", keep, arg0)"
            ),
            "the pub field crosses without a method: {exports_expr}"
        );
    }

    #[test]
    fn seam_params_with_void_return_land_the_void_shape() {
        // CloseHandle(HANDLE) takes a built slot and reports void,
        // with no widened return to carry.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn close(handle: HANDLE) {}
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::recorded_export!(\"test.dll\", \"close\", \
                 \"implemented\", seam_void(rine_types::handles::HANDLE::from_raw(arg0 as _)), \
                 \"win64\", close, arg0)"
            ),
            "the void seam shape lands: {exports_expr}"
        );
    }

    #[test]
    fn partial_and_stubbed_lists_record_their_maturity_tags() {
        // Issue #35: a wrapable export in the `#[partial]` or `#[stubbed]`
        // attribute lane registers the same recording wrapper the
        // implemented list uses, carrying its lane's maturity tag.
        let partial = syn::parse_quote! {
            #[partial]
            pub unsafe extern "win64" fn SetBkMode(hdc: usize, mode: i32) -> i32 {
                0
            }
        };
        let stub = syn::parse_quote! {
            #[stubbed]
            pub unsafe extern "win64" fn GetSystemMetrics(n_index: i32) -> i32 {
                0
            }
        };
        let (mut partial_exports, mut failures) = parse_fn(&partial);
        let (mut stub_exports, stub_failures) = parse_fn(&stub);
        failures.extend(stub_failures);
        partial_exports.append(&mut stub_exports);
        assert!(failures.is_empty(), "{failures:?}");
        let exports = partial_exports;

        let (_, stubs_expr, partials_expr) = generate_trait_methods(&exports);
        assert!(
            partials_expr.contains(
                "rine_dlls::PartialExport { name: \"SetBkMode\", func: \
                 rine_dlls::recorded_export!(\"test.dll\", \"SetBkMode\", \"partial\", scalar, \
                 \"win64\", SetBkMode, arg0, arg1) }"
            ),
            "the partial lane wraps and tags: {partials_expr}"
        );
        assert!(
            stubs_expr.contains(
                "rine_dlls::StubExport { name: \"GetSystemMetrics\", func: \
                 rine_dlls::recorded_export!(\"test.dll\", \"GetSystemMetrics\", \"stubbed\", scalar, \
                 \"win64\", GetSystemMetrics, arg0) }"
            ),
            "the stub lane wraps and tags: {stubs_expr}"
        );
    }

    #[test]
    fn unknown_spellings_stay_bare_in_the_stub_and_partial_lanes() {
        // A seam the vocabulary knows now crosses the wrapper beside the
        // stub and partial lanes (issue #39), exactly like the implemented
        // lane — so this pin holds for spellings the vocabulary does not
        // know: the handle-shaped `HGADGET` and `LPSECURITY_ATTRIBUTES`,
        // both still named by their by-value struct parameters in the
        // #37 report.
        let stub = syn::parse_quote! {
            #[stubbed]
            pub unsafe extern "win64" fn _lclose(hfile: HGADGET) -> HGADGET {
                0
            }
        };
        let partial = syn::parse_quote! {
            #[partial]
            pub unsafe extern "win64" fn CreateDirectoryExA(
                template: LPCSTR,
                attributes: LPSECURITY_ATTRIBUTES,
            ) -> usize {
                0
            }
        };
        let (mut stub_exports, mut failures) = parse_fn(&stub);
        let (mut partial_exports, partial_failures) = parse_fn(&partial);
        failures.extend(partial_failures);
        stub_exports.append(&mut partial_exports);
        assert!(failures.is_empty(), "{failures:?}");
        let exports = stub_exports;

        let (_, stubs_expr, partials_expr) = generate_trait_methods(&exports);
        assert!(
            stubs_expr.contains("as_win_api!(_lclose)"),
            "the bare stub entry stays: {stubs_expr}"
        );
        assert!(
            partials_expr.contains("as_win_api!(CreateDirectoryExA)"),
            "the bare partial entry stays: {partials_expr}"
        );
    }

    #[test]
    fn string_pointer_spellings_cross_the_wrapper() {
        // Issue #40: the four string-pointer spellings sit in the seam
        // vocabulary too — each entry knows its raw pointer type — and an
        // export spelled with them builds every parameter from its slot.
        for (spelling, raw) in [
            ("LPCSTR", "*const u8"),
            ("LPSTR", "*mut u8"),
            ("LPWSTR", "*mut u16"),
            ("LPCWSTR", "*const u16"),
        ] {
            let entry = seam_vocab(spelling).expect(spelling);
            assert_eq!(entry.raw, raw);
            assert_eq!(
                entry.path,
                format!("rine_types::strings::{spelling}"),
                "the vocabulary path lands the rine-types newtype"
            );
        }

        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn SetEnvironmentVariableA(
                name: LPCSTR,
                value: LPCSTR,
            ) -> BOOL {
                BOOL::FALSE
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert!(signature.wrapable, "string seams cross the wrapper");
        assert_eq!(
            signature.param_seams,
            vec![seam_vocab("LPCSTR"), seam_vocab("LPCSTR")]
        );
        assert_eq!(signature.return_seam, seam_vocab("BOOL"));

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "rine_dlls::recorded_export!(\"test.dll\", \"SetEnvironmentVariableA\", \
                 \"implemented\", seam(rine_types::strings::LPCSTR::from_raw(arg0 as _), \
                 rine_types::strings::LPCSTR::from_raw(arg1 as _)), as_raw_ret(), \
                 \"win64\", SetEnvironmentVariableA, arg0, arg1)"
            ),
            "the wrapper carries the string conversions: {exports_expr}"
        );
    }

    #[test]
    fn string_pointer_returns_widen_through_their_seam() {
        // `lstrcpyA` returns the `LPSTR` its plugin spells, so the wrapper
        // widens it through the newtype's `as_raw` seam before the slot.
        let item_fn = syn::parse_quote! {
            #[implemented]
            pub unsafe extern "win64" fn lstrcpyA(
                destination: LPSTR,
                source: LPCSTR,
            ) -> LPSTR {
                destination
            }
        };
        let (exports, failures) = parse_fn(&item_fn);
        assert!(failures.is_empty(), "{failures:?}");
        let signature = exports[0].signature.as_ref().expect("signature");
        assert_eq!(signature.return_seam, seam_vocab("LPSTR"));

        let (exports_expr, _, _) = generate_trait_methods(&exports);
        assert!(
            exports_expr.contains(
                "seam(rine_types::strings::LPSTR::from_raw(arg0 as _), \
                 rine_types::strings::LPCSTR::from_raw(arg1 as _)), as_raw_ret(),"
            ),
            "the LPSTR return widens: {exports_expr}"
        );
    }

    #[test]
    fn seam_shaped_stubs_and_partials_cross_the_wrapper() {
        // The `HFILE` stub that #35 pinned bare is in the vocabulary now
        // (issue #39): the stub lane registers the recording wrapper and
        // its `stubbed` maturity tag beside the built slots.
        let stub = syn::parse_quote! {
            #[stubbed]
            pub unsafe extern "win64" fn _lclose(hfile: HFILE) -> HFILE {
                0
            }
        };
        let (exports, failures) = parse_fn(&stub);
        assert!(failures.is_empty(), "{failures:?}");

        let (_, stubs_expr, _) = generate_trait_methods(&exports);
        assert!(
            stubs_expr.contains(
                "rine_dlls::StubExport { name: \"_lclose\", func: \
                 rine_dlls::recorded_export!(\"test.dll\", \"_lclose\", \"stubbed\", \
                 seam(rine_types::handles::HFILE::from_raw(arg0 as _)), as_raw_ret(), \
                 \"win64\", _lclose, arg0) }"
            ),
            "the vocabulary seam wraps and tags: {stubs_expr}"
        );
    }

    #[test]
    fn rejects_conflicting_statuses() {
        let attrs = vec![
            syn::parse_quote!(#[implemented]),
            syn::parse_quote!(#[stubbed]),
        ];

        let error = parse_export_attributes(&attrs).expect_err("should fail");
        assert!(error.contains("multiple status attributes"));
    }

    #[test]
    fn rejects_duplicate_export_name() {
        let attrs = vec![
            syn::parse_quote!(#[export_name = "a"]),
            syn::parse_quote!(#[export_name = "b"]),
        ];

        let error = parse_export_attributes(&attrs).expect_err("should fail");
        assert!(error.contains("duplicate #[export_name"));
    }
}
