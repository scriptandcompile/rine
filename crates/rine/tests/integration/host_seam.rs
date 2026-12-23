//! The host-seam accessors the DLL plugins resolve (the GDI state cell and
//! last-error value from issues #2 and #5, the session's state bundle from
//! issue #87) must land in the dynamic symbol table of the launcher image
//! that dlopens the plugins. Issue #65 moves the run path into `crates/rine`'s lib target, and
//! a symbol that no launcher code calls could still fall out of the link; this
//! lane pins the export surface the plugin `.so` images resolve against.

use goblin::elf::Elf;

#[test]
fn the_launcher_image_exports_the_host_seam_accessors() {
    let binary = std::fs::read(env!("CARGO_BIN_EXE_rine")).expect("the built launcher binary");
    let elf = Elf::parse(&binary).expect("the launcher binary parses as an ELF image");

    let exported: Vec<&str> = elf
        .dynsyms
        .to_vec()
        .iter()
        .filter_map(|symbol| elf.dynstrtab.get_at(symbol.st_name))
        .collect();

    for accessor in [
        "rine_gdi_state_acquire",
        "rine_last_error_set",
        "rine_last_error_get",
        "rine_session_state_acquire",
    ] {
        assert!(
            exported.contains(&accessor),
            "`{accessor}` is missing from the launcher's dynamic symbol table; \
             the plugin images open it by name when they dlopen",
        );
    }
}
