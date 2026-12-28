//! Per-app configuration types, directory helpers, and TOML I/O.
//!
//! Available when the `config` feature is enabled.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config I/O error at {0}: {1}")]
    Io(PathBuf, #[source] io::Error),

    #[error("failed to parse config at {0}: {1}")]
    Parse(PathBuf, #[source] toml::de::Error),

    #[error("failed to serialise config: {0}")]
    Serialize(#[source] toml::ser::Error),
}

// ---------------------------------------------------------------------------
// Top-level config
// ---------------------------------------------------------------------------

/// Top-level per-application config.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Filesystem / path-translation settings.
    pub filesystem: FilesystemConfig,

    /// Spoofed Windows version reported to the PE.
    pub windows_version: WindowsVersion,

    /// DLL resolution behaviour.
    pub dll: DllConfig,

    /// Dialog/backend behaviour for common dialogs.
    pub dialogs: DialogConfig,

    /// Extra environment variables injected before PE entry.
    pub environment: HashMap<String, String>,

    /// The virtual clock's fixed epoch and the seed knob.
    pub determinism: DeterminismConfig,

    /// How rine's own runtime answers the guest run.
    pub runtime: RuntimeConfig,
}

// ---------------------------------------------------------------------------
// Determinism config
// ---------------------------------------------------------------------------

/// Knobs that make one run answer the next byte-identically.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeterminismConfig {
    /// The fixed clock epoch of the virtual clock, in Unix epoch seconds.
    /// The kernel32 time exports start here and advance forward within a
    /// run; unset, the clock starts at the host wall clock at run start.
    pub epoch: Option<u64>,

    /// The seed every random value rine hands out drives from (issue
    /// #55): the run's seeded random stream starts at it when the run
    /// spells one, and at the host wall clock when it does not, the way
    /// runs behaved before the knob found a consumer.
    pub seed: Option<u64>,
}

// ---------------------------------------------------------------------------
// Runtime config
// ---------------------------------------------------------------------------

/// Runtime behaviour of the loader itself, as the guest run sees it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    /// The disposition a call into a stubbed or unimplemented export obeys:
    /// `terminate` (the default, today's behavior), `return-zero`, or
    /// `raise` (issue #32).
    pub stub_disposition: StubDisposition,

    /// The seconds a guest gets at the exec seam before rine stops the run
    /// (issue #53): when the budget expires, the guest entry point has not
    /// returned, and the run leaves by the launcher's failure exit with its
    /// staged run record. Unset means unbounded — today's behavior.
    pub hang_budget_secs: Option<u64>,
}

/// The configured outcome for a call into a stubbed or unimplemented export
/// (ADR-0001, issue #32). The DLL registry's fallback slot answers the named
/// disposition where it once printed to stderr and aborted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum StubDisposition {
    /// `abort()` reaches the crash path it reaches today: filter, staged
    /// record, exit code. The stderr line is not part of the default run.
    #[default]
    Terminate,
    /// The slot returns 0 and the run keeps working.
    ReturnZero,
    /// The call enters the exception dispatch chain as a synthesized fault
    /// record naming the offending DLL and function.
    Raise,
}

impl StubDisposition {
    /// The byte encoding a registry publishes into its relaxed-ordering
    /// global; [`Self::from_u8`] is its only reader, so the enum owns the
    /// encoding and the mirror stays one mapping.
    pub const fn to_u8(self) -> u8 {
        match self {
            StubDisposition::Terminate => 0,
            StubDisposition::ReturnZero => 1,
            StubDisposition::Raise => 2,
        }
    }

    /// Reads the published byte: a byte no launcher published still names
    /// the default, so a hand-edited global cannot pick a disposition no
    /// config file can spell.
    pub const fn from_u8(encoded: u8) -> Self {
        match encoded {
            1 => StubDisposition::ReturnZero,
            2 => StubDisposition::Raise,
            _ => StubDisposition::Terminate,
        }
    }
}

// ---------------------------------------------------------------------------
// Dialog config
// ---------------------------------------------------------------------------

/// Dialog behaviour settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DialogConfig {
    /// Dialog visual/behavior theme.
    pub theme: DialogTheme,

    /// Native backend preference when native dialogs are used.
    pub native_backend: NativeDialogBackend,
}

impl Default for DialogConfig {
    fn default() -> Self {
        Self {
            theme: DialogTheme::Native,
            native_backend: NativeDialogBackend::Auto,
        }
    }
}

/// Dialog theme selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DialogTheme {
    #[serde(alias = "auto")]
    #[default]
    Native,
    #[serde(alias = "emulated")]
    Windows,
}

/// Native dialog backend preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NativeDialogBackend {
    #[default]
    Auto,
    Portal,
    Gtk,
    Kde,
}

/// Visual style for emulated dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EmulatedDialogTheme {
    Auto,
    Xp,
    Win7,
    Win10,
    #[default]
    WindowsVersion,
    Win11,
}

// ---------------------------------------------------------------------------
// Windows version
// ---------------------------------------------------------------------------

/// Windows version to report via `GetVersionEx` / `RtlGetVersion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WindowsVersion {
    #[serde(alias = "xp")]
    WinXP,
    #[serde(alias = "7", alias = "win7")]
    Win7,
    #[serde(alias = "10", alias = "win10")]
    Win10,
    #[default]
    #[serde(alias = "11", alias = "win11")]
    Win11,
}

impl WindowsVersion {
    /// `(major, minor, build)` tuple matching `OSVERSIONINFOW` semantics.
    pub fn version_triple(self) -> (u32, u32, u32) {
        match self {
            Self::WinXP => (5, 1, 2600),
            Self::Win7 => (6, 1, 7601),
            Self::Win10 => (10, 0, 19045),
            Self::Win11 => (10, 0, 22631),
        }
    }

    /// Human-readable label (e.g. `"Windows 11 (10.0)"`).
    pub fn label(&self) -> &'static str {
        match self {
            Self::WinXP => "Windows XP (5.1.2600)",
            Self::Win7 => "Windows 7 (6.1.7601)",
            Self::Win10 => "Windows 10 (10.0.19045)",
            Self::Win11 => "Windows 11 (10.0.22631)",
        }
    }

    /// All known variants, useful for populating UI dropdowns.
    pub fn all() -> &'static [WindowsVersion] {
        &[Self::WinXP, Self::Win7, Self::Win10, Self::Win11]
    }

    /// Short lowercase key used for filenames (e.g. `"win10"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WinXP => "winxp",
            Self::Win7 => "win7",
            Self::Win10 => "win10",
            Self::Win11 => "win11",
        }
    }
}

impl std::fmt::Display for WindowsVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

// ---------------------------------------------------------------------------
// DLL config
// ---------------------------------------------------------------------------

/// DLL resolution settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DllConfig {
    /// Ordered list of DLL names to try before the built-in registry.
    pub search_order: Vec<String>,

    /// DLLs that should always be stubbed (never loaded from disk):
    /// every export of a forced DLL resolves to the registry's fallback
    /// stub, a call into the slot obeys the disposition the config file's
    /// runtime section names, and the DLL never loads a provider or
    /// built-in implementation for it (issue #61).
    pub force_stub: Vec<String>,

    /// Provider entries registering a provider `.so` and the DLL names it
    /// supplies (issue #57). A DLL named in `search_order` binds from its
    /// config-file provider before the built-ins supply it.
    pub providers: Vec<ProviderEntry>,
}

/// An entry in the config file's `[[dll.providers]]` list: the path to a
/// provider library to register, plus the DLL names it supplies. The
/// launchers register the entries before resolving the guest's imports, so
/// every provider for a DLL is stacked before any of its slots resolve;
/// `search_order` gates which provider-backed DLLs bind from the
/// config-file providers ahead of the built-ins (issue #57).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderEntry {
    /// The provider library to register, spelled as the host filesystem
    /// holds it. A provider that supplies no DLL the guest imports answers
    /// no slot; when the launcher cannot open a provider library it logs an
    /// error, and the DLL keeps whichever providers did load.
    pub so: PathBuf,

    /// The DLL names this provider supplies. They match the registry's
    /// own DLL names: case-insensitive, `.dll` added when missing.
    pub dll_names: Vec<String>,
}

// ---------------------------------------------------------------------------
// Filesystem config
// ---------------------------------------------------------------------------

/// Drive mappings and path-translation options.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesystemConfig {
    /// Root directory under which unmapped drive letters are created
    /// as single-letter subdirectories (`<root>/c`, `<root>/d`, …).
    ///
    /// Defaults to `~/.rine/drives`.
    pub default_root: Option<PathBuf>,

    /// Explicit drive-letter → Linux directory overrides.
    /// Keys are single uppercase ASCII letters (e.g. `"C"`, `"D"`).
    pub drives: HashMap<String, PathBuf>,

    /// When `true`, filename lookups walk the real directory tree to
    /// match names case-insensitively (like Windows NTFS).
    pub case_insensitive: bool,
}

impl Default for FilesystemConfig {
    fn default() -> Self {
        Self {
            default_root: None,
            drives: HashMap::new(),
            case_insensitive: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Directory helpers
// ---------------------------------------------------------------------------

/// The environment variable that names rine's own log filter, per level or
/// per target.
///
/// The named variable holds an `EnvFilter` directive. rine never reads
/// `RUST_LOG`, the tracing-subscriber default: that export belongs to
/// whatever other Rust tool a session has open, and an environment meant
/// for something else must not change what a rine run puts on the guest's
/// stderr channel. The knob is namespaced like `RINE_STATE_DIR` for the
/// same reason.
pub const LOG_ENV: &str = "RINE_LOG";

/// The environment variable that relocates rine's whole state tree.
///
/// The variable names a scratch root: the directory rine's state root is for
/// that run. Everything hangs off it — the per-app state directory, the
/// per-app/per-version registry JSON paths, the filesystem `default_root`
/// fallback, and the run record's default destination. Unset, rine's state
/// root is today's `~/.rine`, byte for byte.
pub const STATE_DIR_ENV: &str = "RINE_STATE_DIR";

/// rine's state root: `~/.rine`, or the scratch root `RINE_STATE_DIR` names.
pub fn rine_root() -> PathBuf {
    let home = home();
    resolve_state_root(std::env::var_os(STATE_DIR_ENV).as_deref(), &home)
}

/// The drive root the filesystem layer maps Windows drive letters onto:
/// `{state root}/drives`, so `C:` lives inside the state tree wherever the
/// state root resolves to (issue #49).
pub fn drives_root() -> PathBuf {
    drives_root_at(&rine_root())
}

fn drives_root_at(state_root: &Path) -> PathBuf {
    state_root.join("drives")
}

/// The rule for one value, so a unit test can name each state root without a
/// process to set the environment for. When the variable carries a non-empty
/// value, that value IS the state root, verbatim. When it is unset or empty,
/// the home directory's `.rine` is.
fn resolve_state_root(state_dir: Option<&std::ffi::OsStr>, home: &Path) -> PathBuf {
    match state_dir {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home.join(".rine"),
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// Produce a short, filesystem-safe identifier from an exe path.
///
/// Format: `<stem>-<hex hash>` (e.g. `hello-a1b2c3d4e5f6g7h8`).
pub fn app_hash(exe_path: &Path) -> String {
    let canonical = exe_path
        .canonicalize()
        .unwrap_or_else(|_| exe_path.to_path_buf());
    let stem = exe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    // Sanitise the stem to be filesystem-safe.
    let stem: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    let mut hasher = DefaultHasher::new();
    canonical.hash(&mut hasher);
    let hash = hasher.finish();
    format!("{}-{:016x}", stem, hash)
}

/// Return the on-disk path where the config for `exe_path` is stored.
pub fn config_path(exe_path: &Path) -> PathBuf {
    app_dir(exe_path).join("config.toml")
}

/// The app state directory: the directory that holds a guest's config,
/// registry state, and default run record.
///
/// Path: `~/.rine/apps/<app-hash>`
pub fn app_dir(exe_path: &Path) -> PathBuf {
    rine_root().join("apps").join(app_hash(exe_path))
}

/// Return the path for the per-app, per-version registry JSON file.
///
/// Path: `~/.rine/apps/<app-hash>/registry-<version>.json`
pub fn registry_path(exe_path: &Path, version: WindowsVersion) -> PathBuf {
    rine_root()
        .join("apps")
        .join(app_hash(exe_path))
        .join(format!("registry-{}.json", version.as_str()))
}

// ---------------------------------------------------------------------------
// Config I/O
// ---------------------------------------------------------------------------

/// Load the config for `exe_path`, returning [`AppConfig::default()`] if
/// no config file exists yet.
pub fn load_config(exe_path: &Path) -> Result<AppConfig, ConfigError> {
    let path = config_path(exe_path);
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    load_config_file(&path)
}

/// Load the whole [`AppConfig`] from one named file — the `--config <path>`
/// seam for a run. Unlike [`load_config`], this consults nothing keyed to
/// the app's identity: the run's config is the named file's whole self, and
/// a missing file answers with an error rather than the default config,
/// because a named file the run cannot read is never an unconfigured run.
pub fn load_config_file(path: &Path) -> Result<AppConfig, ConfigError> {
    let contents =
        std::fs::read_to_string(path).map_err(|e| ConfigError::Io(path.to_path_buf(), e))?;
    let cfg: AppConfig =
        toml::from_str(&contents).map_err(|e| ConfigError::Parse(path.to_path_buf(), e))?;
    Ok(cfg)
}

/// Write `cfg` to disk, creating the app directory if needed.
pub fn save_config(exe_path: &Path, cfg: &AppConfig) -> Result<PathBuf, ConfigError> {
    let path = config_path(exe_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ConfigError::Io(parent.to_path_buf(), e))?;
    }
    let contents = toml::to_string_pretty(cfg).map_err(ConfigError::Serialize)?;
    std::fs::write(&path, contents).map_err(|e| ConfigError::Io(path.clone(), e))?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn a_scratch_root_becomes_rines_state_root() {
        // A named scratch root IS the state root verbatim: app state,
        // registry JSON, and the run record's default destination all hang
        // off it instead of `~/.rine`.
        assert_eq!(
            resolve_state_root(
                Some(OsStr::new("/scratch/rine-state")),
                Path::new("/home/user")
            ),
            PathBuf::from("/scratch/rine-state")
        );
    }

    #[test]
    fn an_unset_or_empty_scratch_root_keeps_the_default_state_root() {
        // Unset or empty, resolution is byte-for-byte today's `~/.rine`.
        for unset in [None, Some(OsStr::new(""))] {
            assert_eq!(
                resolve_state_root(unset, Path::new("/home/user")),
                PathBuf::from("/home/user/.rine"),
                "state dir {unset:?} falls back to the home tree"
            );
        }
    }

    #[test]
    fn the_state_dir_env_names_the_scratch_root() {
        // Reading the variable is the launcher-facing half; the pure
        // resolution above owns the rules.
        assert_eq!(STATE_DIR_ENV, "RINE_STATE_DIR");
    }

    #[test]
    fn the_log_env_names_the_log_knob() {
        // The launcher's filter builder reads this name, not the
        // tracing-subscriber default (issue #9).
        assert_eq!(LOG_ENV, "RINE_LOG");
    }

    #[test]
    fn the_drive_root_hangs_off_whichever_state_root_resolves() {
        // Drive letters map under the state tree, so a scratch-root run keeps
        // its drive state inside the scratch root too (issue #49).
        let home = Path::new("/home/user");
        assert_eq!(
            drives_root_at(&resolve_state_root(None, home)),
            PathBuf::from("/home/user/.rine/drives")
        );
        assert_eq!(
            drives_root_at(&resolve_state_root(
                Some(OsStr::new("/scratch/state")),
                home
            )),
            PathBuf::from("/scratch/state/drives")
        );
    }

    #[test]
    fn a_whole_app_config_parses_from_one_named_file() {
        // The `--config <path>` seam: the whole run config comes from the
        // named file, exactly as a per-app file spells it.
        let dir = unique_temp_dir("config-file");
        let path = dir.join("lane.toml");
        std::fs::write(
            &path,
            "windows_version = \"win7\"\n\n[dll]\nsearch_order = [\"mfc.dll\"]\n\n[environment]\nLANG = \"C\"\n",
        )
        .expect("the config file must be writable");

        let cfg = load_config_file(&path).expect("the named file parses whole");
        assert_eq!(cfg.windows_version, WindowsVersion::Win7);
        assert_eq!(cfg.dll.search_order, vec!["mfc.dll"]);
        assert_eq!(cfg.environment.get("LANG").unwrap(), "C");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_named_config_file_names_itself_in_the_error() {
        let path = unique_temp_dir("config-missing").join("absent.toml");
        let error =
            load_config_file(&path).expect_err("a missing file cannot supply a run's config");
        assert!(matches!(error, ConfigError::Io(missing, _) if missing == path));
    }

    #[test]
    fn an_unparsable_named_config_file_names_itself_in_the_error() {
        let dir = unique_temp_dir("config-bad");
        let path = dir.join("broken.toml");
        std::fs::write(&path, "windows_version = \"win95\"\n").unwrap();

        let error = load_config_file(&path).expect_err("an unknown version cannot parse");
        assert!(matches!(error, ConfigError::Parse(file, _) if file == path));

        std::fs::remove_dir_all(&dir).ok();
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rine-{prefix}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the temp dir must be creatable");
        dir
    }

    #[test]
    fn app_hash_deterministic() {
        let h1 = app_hash(Path::new("/some/fake/path.exe"));
        let h2 = app_hash(Path::new("/some/fake/path.exe"));
        assert_eq!(h1, h2);
    }

    #[test]
    fn app_hash_includes_stem() {
        let h = app_hash(Path::new("/foo/bar/game.exe"));
        assert!(h.starts_with("game-"), "got: {h}");
    }

    #[test]
    fn default_config_roundtrips() {
        let cfg = AppConfig::default();
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert!(parsed.filesystem.case_insensitive);
        assert!(parsed.filesystem.drives.is_empty());
        assert_eq!(parsed.windows_version, WindowsVersion::Win11);
        assert_eq!(parsed.dialogs.theme, DialogTheme::Native);
        assert!(parsed.dll.search_order.is_empty());
        assert!(parsed.environment.is_empty());
        assert_eq!(parsed.determinism.epoch, None);
        assert_eq!(parsed.determinism.seed, None);
        assert_eq!(parsed.runtime.stub_disposition, StubDisposition::Terminate);
        assert_eq!(parsed.runtime.hang_budget_secs, None);
    }

    #[test]
    fn the_determinism_section_parses_the_epoch_and_seed() {
        // Issue #52: the clock epoch and the seed land in one section; a
        // run spelling neither keeps today's host wall clock and no seed.
        let cfg: AppConfig = toml::from_str("[determinism]\nepoch = 961_070_400\nseed = 7\n")
            .expect("the section parses");
        assert_eq!(cfg.determinism.epoch, Some(961_070_400));
        assert_eq!(cfg.determinism.seed, Some(7));

        let empty: AppConfig = toml::from_str("").expect("an empty config parses");
        assert_eq!(empty.determinism.epoch, None);
        assert_eq!(empty.determinism.seed, None);
    }

    #[test]
    fn the_determinism_section_round_trips() {
        let mut cfg = AppConfig::default();
        cfg.determinism.epoch = Some(961_070_400);
        cfg.determinism.seed = Some(7);
        let written = toml::to_string_pretty(&cfg).expect("the section serializes");
        let parsed: AppConfig = toml::from_str(&written).expect("the written section parses");
        assert_eq!(parsed.determinism, cfg.determinism);
    }

    #[test]
    fn an_unknown_determinism_value_fails_to_parse() {
        for toml_text in [
            "[determinism]\nepoch = \"yesterday\"\n",
            "[determinism]\nepoch = 1\nseed = \"dice\"\n",
        ] {
            assert!(
                toml::from_str::<AppConfig>(toml_text).is_err(),
                "for {toml_text}"
            );
        }
    }

    #[test]
    fn stub_dispositions_parse_from_the_runtime_section() {
        // Issue #32: the runtime section names the disposition for calls
        // into the registry's fallback stub, kebab-case as the ADR spells
        // them. No section means `terminate`, today's behavior.
        for (toml_value, expected) in [
            ("terminate", StubDisposition::Terminate),
            ("return-zero", StubDisposition::ReturnZero),
            ("raise", StubDisposition::Raise),
        ] {
            let toml_text = format!("[runtime]\nstub_disposition = \"{toml_value}\"\n");
            let cfg: AppConfig = toml::from_str(&toml_text).expect(&toml_text);
            assert_eq!(cfg.runtime.stub_disposition, expected, "for {toml_value}");
        }
        let empty: AppConfig = toml::from_str("").expect("an empty config parses");
        assert_eq!(empty.runtime.stub_disposition, StubDisposition::Terminate);
    }

    #[test]
    fn an_unknown_stub_disposition_fails_to_parse() {
        let toml_text = "[runtime]\nstub_disposition = \"abort-everything\"\n";
        assert!(toml::from_str::<AppConfig>(toml_text).is_err());
    }

    #[test]
    fn the_runtime_section_carries_the_hang_budget() {
        // Issue #53: the budget spells in whole seconds under `[runtime]`;
        // a run that spells neither stays unbounded, today's behavior.
        let cfg: AppConfig =
            toml::from_str("[runtime]\nhang_budget_secs = 5\n").expect("the budget parses");
        assert_eq!(cfg.runtime.hang_budget_secs, Some(5));

        let empty: AppConfig = toml::from_str("").expect("an empty config parses");
        assert_eq!(empty.runtime.hang_budget_secs, None);
    }

    #[test]
    fn the_hang_budget_round_trips() {
        let mut cfg = AppConfig::default();
        cfg.runtime.hang_budget_secs = Some(5);
        let written = toml::to_string_pretty(&cfg).expect("the budget serializes");
        let parsed: AppConfig = toml::from_str(&written).expect("the written budget parses");
        assert_eq!(parsed.runtime.hang_budget_secs, Some(5));
    }

    #[test]
    fn an_unknown_hang_budget_fails_to_parse() {
        for toml_text in [
            "[runtime]\nhang_budget_secs = \"a minute and a half\"\n",
            "[runtime]\nhang_budget_secs = -1\n",
            "[runtime]\nhang_budget_secs = 1.5\n",
        ] {
            assert!(
                toml::from_str::<AppConfig>(toml_text).is_err(),
                "for {toml_text}"
            );
        }
    }

    #[test]
    fn disposition_bytes_round_trip_and_the_unknown_one_defaults() {
        // The registry global reads its disposition through these (issue #32).
        for (disposition, byte) in [
            (StubDisposition::Terminate, 0),
            (StubDisposition::ReturnZero, 1),
            (StubDisposition::Raise, 2),
        ] {
            assert_eq!(disposition.to_u8(), byte);
            assert_eq!(StubDisposition::from_u8(byte), disposition);
        }
        assert_eq!(StubDisposition::from_u8(9), StubDisposition::Terminate);
    }

    #[test]
    fn provider_entries_register_a_so_with_the_dll_names_it_supplies() {
        // Issue #57: the config file's `dll` section gains provider entries —
        // a provider `.so` path plus the DLL names it supplies.
        let cfg: AppConfig = toml::from_str(
            "[dll]\nsearch_order = [\"kernel32.dll\"]\n\n[[dll.providers]]\nso = \"/opt/fixtures/libfixture_provider.so\"\ndll_names = [\"kernel32.dll\", \"custom.dll\"]\n",
        )
        .expect("the provider entry parses");
        assert_eq!(cfg.dll.search_order, vec!["kernel32.dll"]);
        assert_eq!(
            cfg.dll.providers,
            vec![ProviderEntry {
                so: PathBuf::from("/opt/fixtures/libfixture_provider.so"),
                dll_names: vec!["kernel32.dll".to_owned(), "custom.dll".to_owned()],
            }]
        );
    }

    #[test]
    fn a_run_with_no_provider_entries_keeps_the_list_empty() {
        // Runs without the new config keep working: an absent provider
        // section answers no entries, and a written config round-trips.
        let cfg: AppConfig = toml::from_str("[dll]\nsearch_order = [\"mfc.dll\"]\n")
            .expect("the section parses without entries");
        assert!(cfg.dll.providers.is_empty());

        let mut cfg = AppConfig::default();
        cfg.dll.providers.push(ProviderEntry {
            so: PathBuf::from("/opt/libprovider.so"),
            dll_names: vec!["kernel32.dll".to_owned()],
        });
        let written = toml::to_string_pretty(&cfg).expect("the entry serializes");
        let parsed: AppConfig = toml::from_str(&written).expect("the written entry parses");
        assert_eq!(parsed.dll.providers, cfg.dll.providers);
    }

    #[test]
    fn custom_drives_parse() {
        let toml_str = r#"
[filesystem]
case_insensitive = true

[filesystem.drives]
C = "/mnt/windows"
D = "/media/data"
"#;
        let cfg: AppConfig = toml::from_str(toml_str).unwrap();
        assert!(cfg.filesystem.case_insensitive);
        assert_eq!(
            cfg.filesystem.drives.get("C").unwrap(),
            &PathBuf::from("/mnt/windows")
        );
        assert_eq!(
            cfg.filesystem.drives.get("D").unwrap(),
            &PathBuf::from("/media/data")
        );
    }

    #[test]
    fn windows_version_aliases() {
        for (input, expected) in [
            (r#"windows_version = "xp""#, WindowsVersion::WinXP),
            (r#"windows_version = "winxp""#, WindowsVersion::WinXP),
            (r#"windows_version = "7""#, WindowsVersion::Win7),
            (r#"windows_version = "win7""#, WindowsVersion::Win7),
            (r#"windows_version = "10""#, WindowsVersion::Win10),
            (r#"windows_version = "win10""#, WindowsVersion::Win10),
            (r#"windows_version = "11""#, WindowsVersion::Win11),
            (r#"windows_version = "win11""#, WindowsVersion::Win11),
        ] {
            let cfg: AppConfig = toml::from_str(input).unwrap();
            assert_eq!(cfg.windows_version, expected, "failed for: {input}");
        }
    }

    #[test]
    fn version_triple() {
        assert_eq!(WindowsVersion::WinXP.version_triple(), (5, 1, 2600));
        assert_eq!(WindowsVersion::Win7.version_triple(), (6, 1, 7601));
        assert_eq!(WindowsVersion::Win10.version_triple(), (10, 0, 19045));
        assert_eq!(WindowsVersion::Win11.version_triple(), (10, 0, 22631));
    }

    #[test]
    fn full_config_parse() {
        let toml_str = r#"
windows_version = "win7"

[filesystem]
case_insensitive = true
default_root = "/home/user/.rine/drives"

[filesystem.drives]
C = "/mnt/windows"

[dll]
search_order = ["msvcrt.dll", "kernel32.dll"]
force_stub = ["d3d11.dll"]

[environment]
WINDIR = "C:\\Windows"
LANG = "en_US"
"#;
        let cfg: AppConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.windows_version, WindowsVersion::Win7);
        assert_eq!(cfg.dll.search_order, vec!["msvcrt.dll", "kernel32.dll"]);
        assert_eq!(cfg.dll.force_stub, vec!["d3d11.dll"]);
        assert_eq!(cfg.environment.get("WINDIR").unwrap(), "C:\\Windows");
        assert_eq!(cfg.environment.get("LANG").unwrap(), "en_US");
    }
}
