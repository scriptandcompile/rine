//! The build-script half of the version string: what the tree says about its
//! own git state at compile time (issue #8).

use std::path::Path;
use std::process::Command;

/// The build revision and dirty flag the version string stamps.
pub struct BuildStamp {
    pub revision: String,
    pub dirty: bool,
}

impl BuildStamp {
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
