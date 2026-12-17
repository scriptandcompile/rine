//! The build-script half of a runtime's build identity: what the tree says
//! about its own git state at compile time (issue #8).
//!
//! A build script runs [`BuildStamp::capture`] and stamps the revision into
//! the binary it is compiling, which is what `--version` and the run record
//! name as the build. The launcher and the x86 helper runtime stamp themselves
//! the same way, each from its own build script, so a record says which build
//! ran the guest and — by the host triple its build script handed over — which
//! runtime wrote it.

use std::path::Path;
use std::process::Command;

/// The build revision and dirty flag a build identity stamps.
pub struct BuildStamp {
    pub revision: String,
    pub dirty: bool,
}

impl BuildStamp {
    /// Captures the stamp for the tree at `root` and prints it as
    /// `cargo:rustc-env` lines, which is what a runtime's build script does.
    /// Cargo re-runs a build script that prints no `rerun-if-changed`
    /// whenever a file in the package changes, and that is what refreshes
    /// the stamp.
    pub fn stamp_for_build_script(root: &Path) {
        let stamp = Self::capture(root);
        println!("cargo:rustc-env=RINE_BUILD_REVISION={}", stamp.revision);
        println!("cargo:rustc-env=RINE_BUILD_DIRTY={}", u8::from(stamp.dirty));

        // Cargo hands a build script the triple it is compiling for, and a
        // run record names that triple as the host the runtime was built for.
        let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_owned());
        println!("cargo:rustc-env=RINE_BUILD_HOST_TRIPLE={target}");
    }

    /// Reads git about the tree at `root`. No git tree means a packaged or
    /// tarball build, which still stamps `unknown` rather than no stamp at all.
    pub fn capture(root: &Path) -> BuildStamp {
        let Some(revision) = git(
            root,
            &["--no-optional-locks", "rev-parse", "--short", "HEAD"],
        ) else {
            return BuildStamp {
                revision: "unknown".to_owned(),
                dirty: false,
            };
        };

        let dirty = git(root, &["--no-optional-locks", "status", "--porcelain"])
            .is_some_and(|changes| !changes.is_empty());
        BuildStamp { revision, dirty }
    }
}

/// Runs git in `root`, returning its trimmed stdout unless git is unavailable,
/// not in a tree, or the command failed.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        None
    }
}
