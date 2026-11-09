fn main() {
    // The loader dlopens each reimplemented DLL as a shared object; the
    // provider images resolve the one shared device-context state through
    // `rine_gdi_state_acquire` (issue #2), which requires the host binary
    // to keep its exported symbols in the dynamic symbol table.
    println!("cargo:rustc-link-arg=-Wl,--export-dynamic");
}
