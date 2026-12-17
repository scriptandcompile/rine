use rine_build_stamp::BuildStamp;

fn main() {
    // The loader dlopens each reimplemented DLL as a shared object; the
    // provider images resolve the one shared device-context state through
    // `rine_gdi_state_acquire` (issue #2), which requires the host binary
    // to keep its exported symbols in the dynamic symbol table.
    println!("cargo:rustc-link-arg=-Wl,--export-dynamic");

    // The launcher stamps its build identity — revision, dirty flag, and host
    // triple — which `--version` and the run record name (issue #8).
    BuildStamp::stamp_for_build_script(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
}
