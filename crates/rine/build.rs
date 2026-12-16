#[path = "build_stamp.rs"]
mod build_stamp;

use build_stamp::BuildStamp;

fn main() {
    // The loader dlopens each reimplemented DLL as a shared object; the
    // provider images resolve the one shared device-context state through
    // `rine_gdi_state_acquire` (issue #2), which requires the host binary
    // to keep its exported symbols in the dynamic symbol table.
    println!("cargo:rustc-link-arg=-Wl,--export-dynamic");

    // Cargo re-runs a build script that prints no `rerun-if-changed` whenever
    // a file in the package changes, and that is what refreshes the stamp. A
    // commit touching no launcher file keeps the previous revision until the
    // next launcher edit or a clean build.
    let stamp = BuildStamp::capture(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
    println!("cargo:rustc-env=RINE_BUILD_REVISION={}", stamp.revision);
    println!("cargo:rustc-env=RINE_BUILD_DIRTY={}", u8::from(stamp.dirty));

    // Cargo hands a build script the triple it is compiling for, which is the
    // host triple the run record names.
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_owned());
    println!("cargo:rustc-env=RINE_BUILD_HOST_TRIPLE={target}");
}
