//! Emit the shape table the x86 fallback stub consults (issue #98): every
//! export name the plugin crates publish, with the parameter arity its
//! `extern "stdcall"` signature spells. The x86 guest calls the Win32 API the
//! interface declares — a `stdcall` call whose arguments the callee pops — so
//! the slot answering a stubbed lookup must pop the same words the real export
//! would, and the arity only the plugin sources carry says which those are.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The thunk set `crates/rine-dlls/src/registry.rs` compiles covers: a deeper
/// arity than this needs another thunk beside those macros.
const MAX_PUBLISHED_ARITY: u8 = 15;

fn main() {
    // The table drives the x86 callee cleanup; the x64 fallback thunk pops no
    // arguments and needs no shape, so an x64 build scans nothing.
    let needs_shapes = std::env::var("CARGO_CFG_TARGET_POINTER_WIDTH")
        .is_ok_and(|width| width == "32");

    let out_dir = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let table_path = Path::new(&out_dir).join("export_shapes.rs");

    let scan_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../platform/win32-dll");
    let mut shapes = BTreeMap::new();
    if scan_root.is_dir() {
        let mut sources = Vec::new();
        collect_rust_sources(&scan_root, &mut sources);
        for source in &sources {
            println!("cargo:rerun-if-changed={}", source.display());
            scan_source(source, &mut shapes);
        }
    } else if needs_shapes {
        println!(
            "cargo:warning=plugin crates absent; the fallback stub answers every x86 export with the arity-free thunk"
        );
    }

    let mut table = String::from("&[\n");
    for (name, arity) in &shapes {
        table.push_str(&format!("    ({name:?}, {arity}u8),\n"));
    }
    table.push(']');
    fs::write(&table_path, table).expect("the shape table lands in OUT_DIR");
}

/// True when the `>` at `index` is the tail of a return arrow (`->` or the
/// `dyn Fn() -> T` fat arrow), not a generic list's closing bracket.
fn closes_arrow(bytes: &[u8], index: usize) -> bool {
    let mut previous = index;
    while previous > 0 {
        let candidate = bytes[previous - 1];
        if !candidate.is_ascii_whitespace() {
            return matches!(candidate, b'-' | b'=');
        }
        previous -= 1;
    }
    false
}

fn collect_rust_sources(dir: &Path, sources: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("the plugin crates are readable") {
        let path = entry.expect("the plugin crates are readable").path();
        if path.is_dir() {
            collect_rust_sources(&path, sources);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            sources.push(path);
        }
    }
}

/// Record every `extern "stdcall" fn NAME(params)` in one source file. The
/// parameter count rides a bracket-depth scan, so nested parenthesized types,
/// brackets and dyn-trait angle brackets stay out of the arity.
fn scan_source(path: &Path, shapes: &mut BTreeMap<String, u8>) {
    let text = fs::read_to_string(path).expect("the plugin sources are readable");
    const MARKER: &str = "extern \"stdcall\" fn ";
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while let Some(matched) = text[cursor..].find(MARKER) {
        let name_start = cursor + matched + MARKER.len();
        cursor = name_start;
        let mut name_end = name_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_')
        {
            name_end += 1;
        }
        if name_end == name_start || bytes.get(name_end) != Some(&b'(') {
            continue;
        }
        let name = &text[name_start..name_end];
        let mut depth = 0usize;
        let mut commas = 0usize;
        let mut params_end = None;
        let mut index = name_end;
        while index < bytes.len() {
            match bytes[index] {
                b'(' | b'[' | b'<' => depth += 1,
                b')' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        params_end = Some(index);
                        break;
                    }
                }
                b',' if depth == 1 => commas += 1,
                // The `->` of a return type is not an angle bracket: only a
                // `>` that closes a generic list counts.
                b'>' if closes_arrow(bytes, index) => {}
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        params_end = Some(index);
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        let Some(params_end) = params_end else {
            continue;
        };
        let params = text[name_end + 1..params_end].trim();
        let arity = if params.is_empty() {
            0
        } else {
            commas + 1
        };
        let arity = arity.min(u8::MAX as usize) as u8;
        if arity > MAX_PUBLISHED_ARITY {
            panic!(
                "{} publishes {name} with arity {arity}; registry.rs compiles stub thunks through arity {MAX_PUBLISHED_ARITY} only",
                path.display()
            );
        }
        if let Some(previous) = shapes.insert(name.to_owned(), arity)
            && previous != arity
        {
            panic!(
                "{name} publishes arity {previous} and {arity} across the plugin crates: the fallback shape table needs one shape per export name"
            );
        }
    }
}
