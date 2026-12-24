//! Shared process-wide Windows registry runtime.
//!
//! This crate owns the mutable registry store and persistence/import logic so
//! `rine-types` can remain focused on registry data structures and constants.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rine_types::config::{self, WindowsVersion};
use rine_types::registry::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_CONFIG, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS,
    RegistryKey, RegistryValue, win_ini_section_to_reg_path,
};

/// The process-wide in-memory registry, keyed by predefined root HKEY.
pub struct RegistryStore {
    inner: Mutex<HashMap<isize, RegistryKey>>,
}

impl RegistryStore {
    fn new() -> Self {
        let mut roots = HashMap::new();

        let mut hklm = RegistryKey::new();
        let cv = hklm.create_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        cv.set_value(
            "SystemRoot".into(),
            RegistryValue::String("C:\\Windows".into()),
        );
        cv.set_value(
            "ProductName".into(),
            RegistryValue::String("Windows".into()),
        );
        cv.set_value("CurrentBuild".into(), RegistryValue::String("19045".into()));
        cv.set_value(
            "CurrentBuildNumber".into(),
            RegistryValue::String("19045".into()),
        );
        cv.set_value("CurrentVersion".into(), RegistryValue::String("6.3".into()));
        cv.set_value("CurrentMajorVersionNumber".into(), RegistryValue::Dword(10));
        cv.set_value("CurrentMinorVersionNumber".into(), RegistryValue::Dword(0));
        let cp = hklm.create_subkey("SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage");
        cp.set_value("ACP".into(), RegistryValue::String("1252".into()));
        cp.set_value("OEMCP".into(), RegistryValue::String("437".into()));
        let wcv = hklm.create_subkey("SOFTWARE\\Microsoft\\Windows\\CurrentVersion");
        wcv.set_value(
            "ProgramFilesDir".into(),
            RegistryValue::String("C:\\Program Files".into()),
        );
        wcv.set_value(
            "CommonFilesDir".into(),
            RegistryValue::String("C:\\Program Files\\Common Files".into()),
        );

        let mut hkcu = RegistryKey::new();
        let env = hkcu.create_subkey("Environment");
        env.set_value(
            "TEMP".into(),
            RegistryValue::ExpandString("%USERPROFILE%\\AppData\\Local\\Temp".into()),
        );
        env.set_value(
            "TMP".into(),
            RegistryValue::ExpandString("%USERPROFILE%\\AppData\\Local\\Temp".into()),
        );
        let sf = hkcu
            .create_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders");
        sf.set_value(
            "Desktop".into(),
            RegistryValue::String("C:\\Users\\user\\Desktop".into()),
        );
        sf.set_value(
            "Personal".into(),
            RegistryValue::String("C:\\Users\\user\\Documents".into()),
        );
        sf.set_value(
            "AppData".into(),
            RegistryValue::String("C:\\Users\\user\\AppData\\Roaming".into()),
        );
        sf.set_value(
            "Local AppData".into(),
            RegistryValue::String("C:\\Users\\user\\AppData\\Local".into()),
        );

        pin_canonical_environment(&mut hklm);

        roots.insert(HKEY_LOCAL_MACHINE, hklm);
        roots.insert(HKEY_CURRENT_USER, hkcu);
        roots.insert(HKEY_CLASSES_ROOT, RegistryKey::new());
        roots.insert(HKEY_USERS, RegistryKey::new());
        roots.insert(HKEY_CURRENT_CONFIG, RegistryKey::new());

        Self {
            inner: Mutex::new(roots),
        }
    }

    fn new_for_version_data(ver: VersionDefaults) -> Self {
        let mut roots = HashMap::new();

        let mut hklm = RegistryKey::new();
        populate_hklm(&mut hklm, ver);

        let mut hkcu = RegistryKey::new();
        populate_hkcu(&mut hkcu);

        roots.insert(HKEY_LOCAL_MACHINE, hklm);
        roots.insert(HKEY_CURRENT_USER, hkcu);
        roots.insert(HKEY_CLASSES_ROOT, RegistryKey::new());
        roots.insert(HKEY_USERS, RegistryKey::new());
        roots.insert(HKEY_CURRENT_CONFIG, RegistryKey::new());

        Self {
            inner: Mutex::new(roots),
        }
    }

    fn from_roots(roots: HashMap<isize, RegistryKey>) -> Self {
        Self {
            inner: Mutex::new(roots),
        }
    }

    /// Run a closure with access to a root key.
    pub fn with_root<F, R>(&self, hkey: isize, f: F) -> Option<R>
    where
        F: FnOnce(&RegistryKey) -> R,
    {
        let inner = self.inner.lock().unwrap();
        inner.get(&hkey).map(f)
    }

    /// Run a closure with mutable access to a root key.
    pub fn with_root_mut<F, R>(&self, hkey: isize, f: F) -> Option<R>
    where
        F: FnOnce(&mut RegistryKey) -> R,
    {
        let mut inner = self.inner.lock().unwrap();
        inner.get_mut(&hkey).map(f)
    }
}

struct VersionDefaults {
    product_name: &'static str,
    build: &'static str,
    current_version: &'static str,
    major: u32,
    minor: u32,
}

impl VersionDefaults {
    const WIN_XP: Self = Self {
        product_name: "Windows XP Professional",
        build: "2600",
        current_version: "5.1",
        major: 5,
        minor: 1,
    };
    const WIN7: Self = Self {
        product_name: "Windows 7 Professional",
        build: "7601",
        current_version: "6.1",
        major: 6,
        minor: 1,
    };
    const WIN10: Self = Self {
        product_name: "Windows 10 Pro",
        build: "19045",
        current_version: "6.3",
        major: 10,
        minor: 0,
    };
    const WIN11: Self = Self {
        product_name: "Windows 11 Pro",
        build: "22631",
        current_version: "6.3",
        major: 10,
        minor: 0,
    };
}

fn populate_hklm(root: &mut RegistryKey, ver: VersionDefaults) {
    let cv = root.create_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    cv.set_value(
        "ProductName".into(),
        RegistryValue::String(ver.product_name.into()),
    );
    cv.set_value(
        "CurrentBuild".into(),
        RegistryValue::String(ver.build.into()),
    );
    cv.set_value(
        "CurrentBuildNumber".into(),
        RegistryValue::String(ver.build.into()),
    );
    cv.set_value(
        "CurrentVersion".into(),
        RegistryValue::String(ver.current_version.into()),
    );
    cv.set_value(
        "CurrentMajorVersionNumber".into(),
        RegistryValue::Dword(ver.major),
    );
    cv.set_value(
        "CurrentMinorVersionNumber".into(),
        RegistryValue::Dword(ver.minor),
    );
    cv.set_value(
        "SystemRoot".into(),
        RegistryValue::String("C:\\Windows".into()),
    );

    let cp = root.create_subkey("SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage");
    cp.set_value("ACP".into(), RegistryValue::String("1252".into()));
    cp.set_value("OEMCP".into(), RegistryValue::String("437".into()));

    let wcv = root.create_subkey("SOFTWARE\\Microsoft\\Windows\\CurrentVersion");
    wcv.set_value(
        "ProgramFilesDir".into(),
        RegistryValue::String("C:\\Program Files".into()),
    );
    wcv.set_value(
        "CommonFilesDir".into(),
        RegistryValue::String("C:\\Program Files\\Common Files".into()),
    );

    pin_canonical_environment(root);
}

const CURRENT_VERSION_PATH: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
const CODE_PAGE_PATH: &str = "SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage";

/// The canonical-environment manifest (issue #54) pins what the guest
/// reads for its OS build and ANSI code page: a pinned build number
/// overwrites both `CurrentBuild` values and a pinned code page overwrites
/// `ACP`, over whatever defaults the store started with. A malformed knob
/// fails the run at the launcher, which is the only party that can report
/// it: the store re-parses the manifest defensively and seeds nothing when
/// the parse chokes.
fn pin_canonical_environment(root: &mut RegistryKey) {
    let Ok(manifest) = rine_types::canonical_env::canonical_environment_from_environment() else {
        return;
    };

    if let Some(build) = manifest.os_build() {
        let current_version = root.create_subkey(CURRENT_VERSION_PATH);
        current_version.set_value(
            "CurrentBuild".into(),
            RegistryValue::String(build.to_owned()),
        );
        current_version.set_value(
            "CurrentBuildNumber".into(),
            RegistryValue::String(build.to_owned()),
        );
    }

    if let Some(page) = manifest.code_page() {
        let code_page = root.create_subkey(CODE_PAGE_PATH);
        code_page.set_value("ACP".into(), RegistryValue::String(page.to_string()));
    }
}

fn populate_hkcu(root: &mut RegistryKey) {
    let env = root.create_subkey("Environment");
    env.set_value(
        "TEMP".into(),
        RegistryValue::ExpandString("%USERPROFILE%\\AppData\\Local\\Temp".into()),
    );
    env.set_value(
        "TMP".into(),
        RegistryValue::ExpandString("%USERPROFILE%\\AppData\\Local\\Temp".into()),
    );

    let sf =
        root.create_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders");
    sf.set_value(
        "Desktop".into(),
        RegistryValue::String("C:\\Users\\user\\Desktop".into()),
    );
    sf.set_value(
        "Personal".into(),
        RegistryValue::String("C:\\Users\\user\\Documents".into()),
    );
    sf.set_value(
        "AppData".into(),
        RegistryValue::String("C:\\Users\\user\\AppData\\Roaming".into()),
    );
    sf.set_value(
        "Local AppData".into(),
        RegistryValue::String("C:\\Users\\user\\AppData\\Local".into()),
    );
}

// Owner: the registry runtime's hermetic store, which the `Reg*` APIs answer
// from. Its open keys enter the kernel handle space only as
// `HandleEntry::RegistryKey` rows in the handle table; the store itself maps
// key paths to values. The run's session state bundle owns the store
// (issue #92, roadmap R10e): a second attempt in one process answers its
// own registry rows, seeded from its own version defaults and persisted
// only under the persistence policy its config names (issue #50).
#[derive(Default)]
struct RegistryCell {
    store: OnceLock<RegistryStore>,
}

fn registry_cell() -> &'static RegistryCell {
    rine_types::session_state::state_cell(RegistryCell::default)
}

/// Access the run's registry store.
///
/// If [`init_registry_for_app`] was not called first, returns a store
/// pre-populated with Win11 defaults.
pub fn registry_store() -> &'static RegistryStore {
    registry_cell().store.get_or_init(RegistryStore::new)
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct RegistryStoreSnapshot {
    #[serde(default)]
    hklm: RegistryKey,
    #[serde(default)]
    hkcu: RegistryKey,
    #[serde(default)]
    hkcr: RegistryKey,
    #[serde(default)]
    hku: RegistryKey,
    #[serde(default)]
    hkcc: RegistryKey,
}

fn snapshot_to_store(snap: RegistryStoreSnapshot) -> RegistryStore {
    let mut roots = HashMap::new();
    // A persisted registry file from before a canonical knob was set must
    // not outrank the knob: pin the hives again after reading the file, so
    // the values this run names win.
    let mut hklm = snap.hklm;
    pin_canonical_environment(&mut hklm);
    roots.insert(HKEY_LOCAL_MACHINE, hklm);
    roots.insert(HKEY_CURRENT_USER, snap.hkcu);
    roots.insert(HKEY_CLASSES_ROOT, snap.hkcr);
    roots.insert(HKEY_USERS, snap.hku);
    roots.insert(HKEY_CURRENT_CONFIG, snap.hkcc);
    RegistryStore::from_roots(roots)
}

fn store_to_snapshot(store: &RegistryStore) -> RegistryStoreSnapshot {
    let inner = store.inner.lock().unwrap();
    RegistryStoreSnapshot {
        hklm: inner.get(&HKEY_LOCAL_MACHINE).cloned().unwrap_or_default(),
        hkcu: inner.get(&HKEY_CURRENT_USER).cloned().unwrap_or_default(),
        hkcr: inner.get(&HKEY_CLASSES_ROOT).cloned().unwrap_or_default(),
        hku: inner.get(&HKEY_USERS).cloned().unwrap_or_default(),
        hkcc: inner.get(&HKEY_CURRENT_CONFIG).cloned().unwrap_or_default(),
    }
}

/// Decides whether the per-app, per-version JSON file backs a run's
/// registry store. The launcher names the policy once per run (issue #50);
/// everywhere the registry runtime touches the file, it asks this value
/// first rather than deciding for itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PersistencePolicy {
    /// Read and write the JSON file: the run's store is backed on disk,
    /// today's behaviour for a run that read its per-app config file.
    Persist,
    /// Keep the store the process-wide in-memory one it already is: a run
    /// whose config arrives by flag reads no file and writes none, so two
    /// runs of one guest cannot inherit each other's registry state.
    InMemory,
}

impl PersistencePolicy {
    /// Names the policy from how the run got its config: `true` when the
    /// config arrived by flag (`--config <path>`, issue #49), which makes
    /// the run persist nothing; `false` when the run read its per-app
    /// config file and may keep state.
    pub fn for_named_config(named_config_arrived: bool) -> Self {
        if named_config_arrived {
            PersistencePolicy::InMemory
        } else {
            PersistencePolicy::Persist
        }
    }
}

pub fn init_registry_for_app(
    exe_path: &std::path::Path,
    version: WindowsVersion,
    policy: PersistencePolicy,
) {
    if registry_cell().store.get().is_some() {
        return;
    }

    let store = load_registry_store_for_app(exe_path, version, policy);
    let _ = registry_cell().store.set(store);
}

pub fn reinit_registry_for_app(exe_path: &std::path::Path, version: WindowsVersion) {
    // The config command's own flow always reads the file it writes.
    let store = load_registry_store_for_app(exe_path, version, PersistencePolicy::Persist);

    if let Some(existing) = registry_cell().store.get() {
        let mut existing_inner = existing.inner.lock().unwrap();
        let new_roots = store.inner.into_inner().unwrap_or_else(|e| e.into_inner());
        *existing_inner = new_roots;
        return;
    }

    let _ = registry_cell().store.set(store);
}

fn load_registry_store_for_app(
    exe_path: &std::path::Path,
    version: WindowsVersion,
    policy: PersistencePolicy,
) -> RegistryStore {
    load_registry_store(&config::registry_path(exe_path, version), version, policy)
}

/// Builds a run's registry store. The policy names whether the JSON file
/// at `path` backs that store: an in-memory run answers the version
/// defaults and touches no file, a persisting run reads the file when one
/// exists and writes the version defaults when none does.
fn load_registry_store(
    path: &std::path::Path,
    version: WindowsVersion,
    policy: PersistencePolicy,
) -> RegistryStore {
    if policy == PersistencePolicy::InMemory {
        return build_default_store(version);
    }

    if path.exists() {
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|s| {
                serde_json::from_str::<RegistryStoreSnapshot>(&s).map_err(|e| e.to_string())
            }) {
            Ok(snap) => snapshot_to_store(snap),
            Err(e) => {
                eprintln!(
                    "rine: failed to parse registry file {}: {}, regenerating defaults",
                    path.display(),
                    e
                );
                let store = build_default_store(version);
                save_default_store(&store, path);
                store
            }
        }
    } else {
        let store = build_default_store(version);
        save_default_store(&store, path);
        store
    }
}

fn build_default_store(version: WindowsVersion) -> RegistryStore {
    let ver_data = match version {
        WindowsVersion::WinXP => VersionDefaults::WIN_XP,
        WindowsVersion::Win7 => VersionDefaults::WIN7,
        WindowsVersion::Win10 => VersionDefaults::WIN10,
        WindowsVersion::Win11 => VersionDefaults::WIN11,
    };
    RegistryStore::new_for_version_data(ver_data)
}

fn save_default_store(store: &RegistryStore, path: &std::path::Path) {
    let snap = store_to_snapshot(store);
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!(
            "rine: failed to create registry dir {}: {}",
            parent.display(),
            e
        );
        return;
    }
    match serde_json::to_string_pretty(&snap) {
        Ok(json) => {
            if let Err(e) = std::fs::write(path, &json) {
                eprintln!(
                    "rine: failed to write registry file {}: {}",
                    path.display(),
                    e
                );
            }
        }
        Err(e) => {
            eprintln!("rine: failed to serialise registry defaults: {}", e);
        }
    }
}

pub fn save_registry_for_app(
    exe_path: &std::path::Path,
    version: WindowsVersion,
) -> Result<std::path::PathBuf, String> {
    let path = config::registry_path(exe_path, version);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    let snap = store_to_snapshot(registry_store());
    let json = serde_json::to_string_pretty(&snap)
        .map_err(|e| format!("failed to serialize registry snapshot: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn import_win_ini(path: &std::path::Path) {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return,
    };

    let store = registry_store();
    let mut current_section = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            if let Some(end) = trimmed.find(']') {
                current_section = trimmed[1..end].trim().to_string();
            }
            continue;
        }
        if current_section.is_empty() {
            continue;
        }
        if let Some(eq) = trimmed.find('=') {
            let key = trimmed[..eq].trim();
            let value = trimmed[eq + 1..].trim();
            let reg_path = win_ini_section_to_reg_path(&current_section);
            store.with_root_mut(HKEY_CURRENT_USER, |root| {
                root.create_subkey(&reg_path)
                    .set_value(key.to_string(), RegistryValue::String(value.to_string()));
            });
        }
    }
}

pub fn try_import_win_ini_for_app(exe_path: &std::path::Path, policy: PersistencePolicy) {
    // The win.ini import follows the persistence policy the store reads: a
    // A run that persists nothing (issue #50) imports no win.ini either:
    // those files live in the state tree the run never consults, so the
    // policy that gates the store gates this step too.
    if policy == PersistencePolicy::InMemory {
        return;
    }
    let root = config::rine_root();
    let app_ini = root
        .join("apps")
        .join(config::app_hash(exe_path))
        .join("win.ini");
    if app_ini.exists() {
        import_win_ini(&app_ini);
        return;
    }
    let global_ini = root.join("win.ini");
    if global_ini.exists() {
        import_win_ini(&global_ini);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    fn product_name(store: &RegistryStore) -> Option<String> {
        store
            .with_root(HKEY_LOCAL_MACHINE, |root| {
                root.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
                    .and_then(|k| k.get_value("ProductName"))
                    .and_then(|v| match v {
                        RegistryValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
            })
            .flatten()
    }

    fn unique_policy_path(kind: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "registry-policy-{kind}-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    #[serial]
    fn the_persist_policy_writes_and_reads_the_json_file() {
        let path = unique_policy_path("persist");
        let store = load_registry_store(&path, WindowsVersion::Win7, PersistencePolicy::Persist);
        assert_eq!(
            product_name(&store).as_deref(),
            Some("Windows 7 Professional"),
            "the version's defaults fill the store"
        );
        assert!(
            path.exists(),
            "the persist policy writes the JSON file the store is backed by"
        );
        let store = load_registry_store(&path, WindowsVersion::Win7, PersistencePolicy::Persist);
        assert_eq!(
            product_name(&store).as_deref(),
            Some("Windows 7 Professional"),
            "the persist policy reads the file back"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    #[serial]
    fn the_in_memory_policy_touches_no_file() {
        // A hermetic load (issue #50) fills the version defaults in memory
        // and leaves the JSON path — and its parent — untouched.
        let path = unique_policy_path("in-memory");
        let store = load_registry_store(&path, WindowsVersion::Win10, PersistencePolicy::InMemory);
        assert_eq!(
            product_name(&store).as_deref(),
            Some("Windows 10 Pro"),
            "the version's defaults fill the in-memory store"
        );
        assert!(
            !path.exists(),
            "an in-memory load reads and writes no JSON file"
        );
    }

    #[test]
    #[serial]
    fn global_store_has_hklm() {
        let store = registry_store();
        let result = store.with_root(HKEY_LOCAL_MACHINE, |root| {
            root.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
                .and_then(|k| k.get_value("ProductName"))
                .is_some()
        });
        assert_eq!(result, Some(true));
    }

    #[test]
    #[serial]
    fn write_to_global_store() {
        let store = registry_store();
        store.with_root_mut(HKEY_CURRENT_USER, |root| {
            let key = root.create_subkey("Software\\TestApp");
            key.set_value("Setting".into(), RegistryValue::Dword(99));
        });
        let val = store.with_root(HKEY_CURRENT_USER, |root| {
            root.open_subkey("Software\\TestApp")
                .and_then(|k| k.get_value("Setting"))
                .map(|v| matches!(v, RegistryValue::Dword(99)))
        });
        assert_eq!(val, Some(Some(true)));
    }

    fn registry_string(store: &RegistryStore, path: &str, name: &str) -> Option<String> {
        store
            .with_root(HKEY_LOCAL_MACHINE, |root| {
                root.open_subkey(path)
                    .and_then(|k| k.get_value(name))
                    .and_then(|v| match v {
                        RegistryValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
            })
            .flatten()
    }

    // SAFETY: the canonical knobs are read only by these tests and the
    // seeding store, never concurrently.
    #[test]
    #[serial]
    fn canonical_knobs_pin_the_build_and_code_page() {
        unsafe {
            std::env::set_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD, "22631");
            std::env::set_var(rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE, "65001");
        }
        let store = RegistryStore::new();
        unsafe {
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD);
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE);
        }

        let current = registry_string(&store, CURRENT_VERSION_PATH, "CurrentBuild");
        assert_eq!(current.as_deref(), Some("22631"));
        let number = registry_string(&store, CURRENT_VERSION_PATH, "CurrentBuildNumber");
        assert_eq!(number.as_deref(), Some("22631"));
        let acp = registry_string(&store, CODE_PAGE_PATH, "ACP");
        assert_eq!(acp.as_deref(), Some("65001"));
        // The manifest names one code page, the ANSI page; the OEM page
        // keeps today's default.
        let oem = registry_string(&store, CODE_PAGE_PATH, "OEMCP");
        assert_eq!(oem.as_deref(), Some("437"));
    }

    #[test]
    #[serial]
    fn no_canonical_knobs_keep_todays_defaults() {
        unsafe {
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD);
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE);
        }
        let store = RegistryStore::new();
        let current = registry_string(&store, CURRENT_VERSION_PATH, "CurrentBuild");
        assert_eq!(current.as_deref(), Some("19045"));
        let acp = registry_string(&store, CODE_PAGE_PATH, "ACP");
        assert_eq!(acp.as_deref(), Some("1252"));
    }

    #[test]
    #[serial]
    fn a_malformed_canonical_knob_keeps_todays_defaults() {
        // The launcher failed runs on malformed knobs at startup already,
        // so the seeding keeps the defaults and reports nothing.
        unsafe {
            std::env::set_var(
                rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE,
                "not-a-page",
            );
        }
        let store = RegistryStore::new();
        unsafe {
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE);
        }
        let acp = registry_string(&store, CODE_PAGE_PATH, "ACP");
        assert_eq!(acp.as_deref(), Some("1252"));
    }

    #[test]
    #[serial]
    fn canonical_knobs_outrank_the_version_defaults() {
        unsafe {
            std::env::set_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD, "12345");
        }
        let store = load_registry_store(
            &unique_policy_path("canonical-pin"),
            WindowsVersion::Win7,
            PersistencePolicy::InMemory,
        );
        unsafe {
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD);
        }
        let current = registry_string(&store, CURRENT_VERSION_PATH, "CurrentBuild");
        assert_eq!(current.as_deref(), Some("12345"));
        // The version default still names everything the knob did not pin.
        let name = registry_string(&store, CURRENT_VERSION_PATH, "ProductName");
        assert_eq!(name.as_deref(), Some("Windows 7 Professional"));
    }

    #[test]
    #[serial]
    fn canonical_knobs_outrank_a_persisted_registry_file() {
        // One persisting run writes its defaults, and the re-read of that
        // file must not let the stored defaults outrank the knobs this run
        // names: the file is older than the pin.
        let path = unique_policy_path("canonical-repin");
        let _ = load_registry_store(&path, WindowsVersion::Win10, PersistencePolicy::Persist);
        assert!(
            path.exists(),
            "a persisting run writes the JSON file behind its store"
        );
        unsafe {
            std::env::set_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD, "22631");
            std::env::set_var(rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE, "65001");
        }
        let store = load_registry_store(&path, WindowsVersion::Win10, PersistencePolicy::Persist);
        unsafe {
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD);
            std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_CODE_PAGE);
        }
        assert_eq!(
            registry_string(&store, CURRENT_VERSION_PATH, "CurrentBuild").as_deref(),
            Some("22631"),
            "a pinned build outranks the stored one"
        );
        assert_eq!(
            registry_string(&store, CODE_PAGE_PATH, "ACP").as_deref(),
            Some("65001"),
            "a pinned code page outranks the stored one"
        );
    }
}
