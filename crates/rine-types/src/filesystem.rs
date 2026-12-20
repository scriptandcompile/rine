//! Path translation — maps the Windows paths a guest names onto host
//! directories, honoring the run's `[filesystem.drives]` mappings and its
//! `default_root` fallback.
//!
//! Available when the `config` feature is enabled, because the translation
//! reads the run's [`FilesystemConfig`](crate::config::FilesystemConfig).
//!
//! Features:
//! - Drive letter mapping (each letter → a host directory, configurable)
//! - Backslash → forward-slash conversion
//! - Optional case-insensitive lookup (find the real filename on disk)
//! - `\\?\` long path prefix stripping
//!
//! UNC paths (`\\server\share`) answer `PathError::UncNotSupported` until
//! UNC translation lands.
//!
//! The launcher publishes the config file the run read
//! ([`CONFIG_FILE_ENV`]) before PE entry, so every image in the process
//! translates guest paths with the same drive mappings (issue #51).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use thiserror::Error;

use crate::config::FilesystemConfig;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum PathError {
    #[error("empty path")]
    Empty,

    #[error("invalid drive letter: {0:?}")]
    InvalidDrive(String),

    #[error("relative Windows path without a current drive: {0:?}")]
    RelativeWithoutDrive(String),

    #[error("UNC paths are not yet supported: {0:?}")]
    UncNotSupported(String),
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Configurable drive mappings and path-translation options.
///
/// Built from the per-app configuration's filesystem section.
#[derive(Debug, Clone)]
pub struct PathTranslator {
    /// Map from uppercase drive letter → host directory.
    /// e.g. `'C'` → `/home/user/.rine/drives/c`
    drives: HashMap<char, PathBuf>,

    /// Fallback root used for drives that have no explicit mapping.
    /// The drive letter (lower-cased) is appended as a subdirectory.
    /// e.g. `~/.rine/drives` → drive `D:` maps to `~/.rine/drives/d`.
    default_root: PathBuf,

    /// When `true`, path lookups walk the filesystem to find the first
    /// entry whose name matches case-insensitively.  Expensive but
    /// necessary for some Windows programs.
    case_insensitive: bool,
}

impl PathTranslator {
    // -- constructors -------------------------------------------------------

    /// Create a translator with the default drive root (`~/.rine/drives`,
    /// or the drive root under the scratch root when `RINE_STATE_DIR` names
    /// one).
    pub fn new() -> Self {
        let default_root = crate::config::drives_root();

        Self {
            drives: HashMap::new(),
            default_root,
            case_insensitive: false,
        }
    }

    /// Create a translator with a custom default root (useful for testing).
    pub fn with_root(root: PathBuf) -> Self {
        Self {
            drives: HashMap::new(),
            default_root: root,
            case_insensitive: false,
        }
    }

    /// Register an explicit mapping for a drive letter.
    pub fn map_drive(&mut self, letter: char, target: PathBuf) {
        self.drives.insert(letter.to_ascii_uppercase(), target);
    }

    // -- translation --------------------------------------------------------

    /// Translate a Windows path string to a host [`PathBuf`].
    ///
    /// Handles:
    ///  - `\\?\` and `\\.\` prefixes (stripped)
    ///  - `C:\...` absolute paths (drive mapped)
    ///  - UNC `\\server\share\...` paths (error for now)
    ///  - Relative paths like `subdir\file.txt` (resolved under `current_drive`)
    ///  - Backslash → forward slash conversion
    pub fn translate(
        &self,
        win_path: &str,
        current_drive: Option<char>,
    ) -> Result<PathBuf, PathError> {
        if win_path.is_empty() {
            return Err(PathError::Empty);
        }

        // Normalize separators: backslash → forward slash.
        let normalized = win_path.replace('\\', "/");

        // Strip Windows extended-length and device prefixes.
        let stripped = strip_path_prefix(&normalized);

        // Try to detect UNC.
        if stripped.starts_with("//") {
            return Err(PathError::UncNotSupported(win_path.to_owned()));
        }

        // Check for drive-letter absolute path: `X:/...`
        if let Some((drive, rest)) = parse_drive_prefix(stripped) {
            let linux_root = self.drive_root(drive)?;
            return Ok(join_and_clean(&linux_root, rest));
        }

        // Relative path — needs a current drive context.
        match current_drive {
            Some(d) => {
                let linux_root = self.drive_root(d)?;
                Ok(join_and_clean(&linux_root, stripped))
            }
            None => Err(PathError::RelativeWithoutDrive(win_path.to_owned())),
        }
    }

    /// Translate and then optionally resolve case-insensitively.
    ///
    /// If `self.case_insensitive` is `true`, each component is matched
    /// against the actual directory listing on disk.  Otherwise this is
    /// equivalent to [`translate`](Self::translate).
    pub fn translate_resolve(
        &self,
        win_path: &str,
        current_drive: Option<char>,
    ) -> Result<PathBuf, PathError> {
        let translated = self.translate(win_path, current_drive)?;

        if self.case_insensitive {
            Ok(resolve_case_insensitive(&translated))
        } else {
            Ok(translated)
        }
    }

    /// Translate one path the guest file layer opens: a host absolute path
    /// passes through unchanged, a drive-letter path maps through this
    /// translator, and a guest-relative path stays host-relative with its
    /// separators normalized.
    ///
    /// The file layer never carries a current drive, so a path with no
    /// drive letter keeps the meaning the guest's own CWD would give it.
    pub fn translate_guest_path(&self, win_path: &str) -> PathBuf {
        if win_path.starts_with('/') {
            return PathBuf::from(win_path);
        }

        match self.translate_resolve(win_path, None) {
            Ok(path) => path,
            // A path with no drive letter to map: the guest's own
            // directory takes it, so only the separators change.
            Err(_) => PathBuf::from(win_path.replace('\\', "/")),
        }
    }

    /// Return the host directory for a given drive letter.
    fn drive_root(&self, letter: char) -> Result<PathBuf, PathError> {
        let upper = letter.to_ascii_uppercase();

        if !upper.is_ascii_alphabetic() {
            return Err(PathError::InvalidDrive(letter.to_string()));
        }

        if let Some(mapped) = self.drives.get(&upper) {
            return Ok(mapped.clone());
        }

        // Fall back to default_root/<lowercase letter>
        Ok(self
            .default_root
            .join(upper.to_ascii_lowercase().to_string()))
    }
}

impl Default for PathTranslator {
    fn default() -> Self {
        Self::new()
    }
}

/// Builds the translator a filesystem section describes.
impl FilesystemConfig {
    /// Build the translator this section describes: its explicit drive
    /// mappings, its `default_root` fallback, and its case-insensitive
    /// lookup.
    pub fn to_translator(&self) -> PathTranslator {
        let mut translator = match &self.default_root {
            Some(root) => PathTranslator::with_root(root.clone()),
            None => PathTranslator::new(),
        };

        for (letter, target) in &self.drives {
            // A `[filesystem.drives]` key names one drive letter: exactly
            // one ASCII letter. Anything else names no drive, and reading
            // it would guess at the intended letter, so it goes unused.
            let mut chars = letter.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) if ch.is_ascii_alphabetic() => {
                    translator.map_drive(ch, target.clone())
                }
                _ => {}
            }
        }

        translator.case_insensitive = self.case_insensitive;
        translator
    }
}

// ---------------------------------------------------------------------------
// The run's own translator
// ---------------------------------------------------------------------------

/// Names the config file the run read. A launcher publishes the file before
/// PE entry, so the guest file layer maps drive letters with the same
/// `[filesystem.drives]` mappings and `default_root` the launcher loaded
/// (issue #51). An unset variable means the run published no config file,
/// so the translator maps drives the default way.
pub const CONFIG_FILE_ENV: &str = "RINE_CONFIG_FILE";

/// Publish `path` as the config file the run read, so every plugin image
/// loaded afterwards translates guest paths with the run's drive mappings
/// (issue #51). Both launchers publish this way before PE entry.
///
/// # Safety
///
/// Call before PE entry, while no thread has read the environment since:
/// the variable must land before any other thread reads it.
pub unsafe fn publish_config_file(path: &Path) {
    // SAFETY: the caller upholds the single-threaded invariant above.
    unsafe { std::env::set_var(CONFIG_FILE_ENV, path) };
}

/// Read the filesystem section out of the config file the launcher
/// published. When that file cannot be read, this falls back to the default
/// section: a run whose config carries no filesystem section maps drives the
/// default way.
pub fn published_filesystem_config() -> FilesystemConfig {
    match std::env::var_os(CONFIG_FILE_ENV) {
        Some(path) => match crate::config::load_config_file(Path::new(&path)) {
            Ok(config) => config.filesystem,
            Err(error) => {
                tracing::warn!(
                    config = %Path::new(&path).display(),
                    error = %error,
                    "the published config file supplies no drive mappings"
                );
                FilesystemConfig::default()
            }
        },
        None => FilesystemConfig::default(),
    }
}

/// Read the determinism section out of the config file the launcher
/// published (issue #52). When that file cannot be read, this falls back to
/// the default section: the run's time exports answer from the host wall
/// clock, the way they did before the virtual clock landed.
pub fn published_determinism_config() -> crate::config::DeterminismConfig {
    match std::env::var_os(CONFIG_FILE_ENV) {
        Some(path) => match crate::config::load_config_file(Path::new(&path)) {
            Ok(config) => config.determinism,
            Err(error) => {
                tracing::warn!(
                    config = %Path::new(&path).display(),
                    error = %error,
                    "the published config file supplies no clock epoch"
                );
                crate::config::DeterminismConfig::default()
            }
        },
        None => crate::config::DeterminismConfig::default(),
    }
}

/// The translator this process's guest file layer translates paths with,
/// built once from the run's published config file.
///
/// The launcher publishes [`CONFIG_FILE_ENV`] before PE entry, so the first
/// path translation sees the run's mappings; a run that never published one
/// maps drives the default way.
pub fn run_translator() -> &'static PathTranslator {
    // Process-wide static owned by the guest file layer of every image in
    // the process. It addresses no handle space: a translator holds no
    // handles, only the run's drive mappings. It builds on first use, after
    // the launcher published the run's config file.
    static TRANSLATOR: LazyLock<PathTranslator> =
        LazyLock::new(|| published_filesystem_config().to_translator());

    &TRANSLATOR
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Strip `\\?\`, `\\.\`, `//?/`, `//./` prefixes.
fn strip_path_prefix(path: &str) -> &str {
    // After backslash normalization these appear as `//?/` or `//./`.
    for prefix in &["//?/", "//./"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return rest;
        }
    }
    path
}

/// Parse `X:/rest` or `X:rest` — returns `(drive_letter, remainder)`.
fn parse_drive_prefix(path: &str) -> Option<(char, &str)> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let rest = &path[2..];
        // Skip the leading `/` if present (e.g. `C:/foo` → `foo`).
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        Some((drive, rest))
    } else {
        None
    }
}

/// Join a linux root with the remaining Windows-style path, cleaning up
/// `.` and `..` components (purely lexical — no I/O).
fn join_and_clean(root: &Path, relative: &str) -> PathBuf {
    let mut result = root.to_path_buf();

    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => {} // skip `.`
            Component::ParentDir if result.starts_with(root) && result != root => {
                result.pop();
            }
            Component::Normal(seg) => result.push(seg),
            // RootDir, Prefix — shouldn't appear in the relative remainder.
            _ => {}
        }
    }

    result
}

/// Walk `path` from the root, resolving each component case-insensitively
/// by scanning the directory listing. If a component can't be found, the
/// remaining tail is appended in its original casing.
fn resolve_case_insensitive(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    let mut components = path.components().peekable();

    // Preserve the root / prefix as-is.
    while let Some(comp) = components.peek() {
        match comp {
            Component::Prefix(p) => {
                resolved.push(p.as_os_str());
                components.next();
            }
            Component::RootDir => {
                resolved.push(Component::RootDir);
                components.next();
            }
            _ => break,
        }
    }

    for component in components {
        match component {
            Component::Normal(seg) => {
                let target = seg.to_string_lossy();
                match find_case_match(&resolved, &target) {
                    Some(found) => resolved.push(found),
                    None => resolved.push(seg), // keep original casing
                }
            }
            other => resolved.push(other),
        }
    }

    resolved
}

/// Scan `dir` for an entry whose name matches `name` case-insensitively.
/// Returns the real filename on match, or `None`.
fn find_case_match(dir: &Path, name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let entries = std::fs::read_dir(dir).ok()?;

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let s = fname.to_string_lossy();
        if s.to_ascii_lowercase() == lower {
            return Some(s.into_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn translator(root: &str) -> PathTranslator {
        PathTranslator::with_root(PathBuf::from(root))
    }

    // -- basic drive mapping ------------------------------------------------

    #[test]
    fn absolute_c_drive_path() {
        let t = translator("/mnt/rine");
        let result = t
            .translate(r"C:\Windows\System32\notepad.exe", None)
            .unwrap();
        assert_eq!(
            result,
            PathBuf::from("/mnt/rine/c/Windows/System32/notepad.exe")
        );
    }

    #[test]
    fn drive_letter_is_case_insensitive() {
        let t = translator("/mnt/rine");
        let lower = t.translate(r"c:\file.txt", None).unwrap();
        let upper = t.translate(r"C:\file.txt", None).unwrap();
        assert_eq!(lower, upper);
    }

    #[test]
    fn explicit_drive_mapping() {
        let mut t = translator("/mnt/rine");
        t.map_drive('D', PathBuf::from("/media/data"));
        let result = t.translate(r"D:\Games\app.exe", None).unwrap();
        assert_eq!(result, PathBuf::from("/media/data/Games/app.exe"));
    }

    #[test]
    fn unmapped_drive_falls_back_to_default() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"E:\something", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/e/something"));
    }

    // -- non-ASCII host paths -----------------------------------------------
    // The calxgloss wire contract's "host-path drive mapping tolerates
    // non-ASCII host paths" lands on these paths (issue #51).

    #[test]
    fn explicit_drive_mapping_holds_a_non_ascii_host_path() {
        let mut t = translator("/mnt/rine");
        t.map_drive('D', PathBuf::from("/mnt/ünïcödé/drive"));
        let result = t.translate(r"D:\Games\app.exe", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/ünïcödé/drive/Games/app.exe"));
    }

    #[test]
    fn default_root_holds_a_non_ascii_host_path() {
        let t = PathTranslator::with_root(PathBuf::from("/mnt/ünïcödé"));
        let result = t.translate(r"D:\something", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/ünïcödé/d/something"));
    }

    // -- the guest file layer's own translation -----------------------------

    #[test]
    fn guest_path_maps_its_mapped_drive() {
        let mut t = translator("/mnt/rine");
        t.map_drive('D', PathBuf::from("/media/data"));
        assert_eq!(
            t.translate_guest_path(r"D:\app.exe"),
            PathBuf::from("/media/data/app.exe")
        );
    }

    #[test]
    fn guest_path_keeps_a_host_absolute_path() {
        let t = translator("/mnt/rine");
        assert_eq!(
            t.translate_guest_path("/etc/foo.ini"),
            PathBuf::from("/etc/foo.ini")
        );
    }

    #[test]
    fn guest_path_keeps_a_relative_path_as_a_host_relative_path() {
        let t = translator("/mnt/rine");
        assert_eq!(
            t.translate_guest_path(r"subdir\file.txt"),
            PathBuf::from("subdir/file.txt")
        );
    }

    // -- prefix stripping ---------------------------------------------------

    #[test]
    fn long_path_prefix_stripped() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"\\?\C:\very\long\path.txt", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/very/long/path.txt"));
    }

    #[test]
    fn device_prefix_stripped() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"\\.\C:\dev\file", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/dev/file"));
    }

    // -- relative paths -----------------------------------------------------

    #[test]
    fn relative_path_with_current_drive() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"subdir\file.txt", Some('C')).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/subdir/file.txt"));
    }

    #[test]
    fn relative_path_without_drive_is_error() {
        let t = translator("/mnt/rine");
        assert!(t.translate(r"subdir\file.txt", None).is_err());
    }

    // -- dot components -----------------------------------------------------

    #[test]
    fn dot_components_resolved() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"C:\foo\.\bar\..\baz.txt", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/foo/baz.txt"));
    }

    #[test]
    fn parent_does_not_escape_drive_root() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"C:\..\..\..\etc\passwd", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/etc/passwd"));
    }

    // -- edge cases ---------------------------------------------------------

    #[test]
    fn empty_path_is_error() {
        let t = translator("/mnt/rine");
        assert!(matches!(t.translate("", None), Err(PathError::Empty)));
    }

    #[test]
    fn unc_path_returns_error() {
        let t = translator("/mnt/rine");
        assert!(matches!(
            t.translate(r"\\server\share\file", None),
            Err(PathError::UncNotSupported(_))
        ));
    }

    #[test]
    fn forward_slashes_work() {
        let t = translator("/mnt/rine");
        let result = t.translate("C:/Users/test/file.txt", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/Users/test/file.txt"));
    }

    #[test]
    fn drive_root_only() {
        let t = translator("/mnt/rine");
        let result = t.translate(r"C:\", None).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c"));
    }

    #[test]
    fn drive_colon_no_slash() {
        let t = translator("/mnt/rine");
        let result = t.translate("C:file.txt", Some('C')).unwrap();
        assert_eq!(result, PathBuf::from("/mnt/rine/c/file.txt"));
    }

    // -- case-insensitive resolution ----------------------------------------

    #[test]
    fn case_insensitive_resolves_existing_dir() {
        // This test operates on real filesystem, so use /tmp.
        let root = std::env::temp_dir().join("rine_test_ci");
        let drive_dir = root.join("c");
        let sub = drive_dir.join("MyFolder");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("Hello.TXT"), b"hi").unwrap();

        let mut t = PathTranslator::with_root(root.clone());
        t.case_insensitive = true;

        let result = t.translate_resolve(r"C:\myfolder\hello.txt", None).unwrap();
        // Should find the real casing.
        assert_eq!(result, drive_dir.join("MyFolder").join("Hello.TXT"));

        // Cleanup.
        let _ = std::fs::remove_dir_all(&root);
    }

    // -- what a run's filesystem section builds -----------------------------

    #[test]
    fn a_filesystem_section_applies_its_mappings_to_the_guest_path() {
        let section = FilesystemConfig {
            default_root: Some(PathBuf::from("/tmp/rine_test")),
            drives: [("D".to_owned(), PathBuf::from("/media/games"))]
                .into_iter()
                .collect(),
            case_insensitive: false,
        };

        let translator = section.to_translator();
        assert_eq!(
            translator.translate_guest_path(r"D:\app.exe"),
            PathBuf::from("/media/games/app.exe")
        );
    }

    #[test]
    fn a_filesystem_section_falls_back_to_its_default_root() {
        let section = FilesystemConfig {
            default_root: Some(PathBuf::from("/tmp/rine_test")),
            ..FilesystemConfig::default()
        };

        let translator = section.to_translator();
        assert_eq!(
            translator.translate_guest_path(r"E:\app.exe"),
            PathBuf::from("/tmp/rine_test/e/app.exe")
        );
    }

    #[test]
    fn a_filesystem_section_holds_a_non_ascii_host_path_end_to_end() {
        // The wire contract's tolerance: a mapping whose host path carries
        // non-ASCII bytes still answers the guest's create, write, and read.
        let root = std::env::temp_dir().join("rine-non-ascii-drive");
        let host = root.join("ünïcödé");
        std::fs::create_dir_all(&host).unwrap();

        let section = FilesystemConfig {
            default_root: None,
            drives: [("D".to_owned(), host.clone())].into_iter().collect(),
            case_insensitive: false,
        };

        let guest_path = section
            .to_translator()
            .translate_guest_path(r"D:\probe.txt");
        assert_eq!(guest_path, host.join("probe.txt"));
        std::fs::write(&guest_path, "mapped drive").unwrap();
        assert_eq!(
            std::fs::read_to_string(&guest_path).unwrap(),
            "mapped drive"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
