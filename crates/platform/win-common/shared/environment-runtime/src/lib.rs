//! The Windows environment variable store a session's run answers from.
//!
//! Windows PE executables reference variables like `%USERPROFILE%`,
//! `%TEMP%`, `%SYSTEMROOT%`, etc. This module maintains a per-run store
//! seeded with sensible defaults that map well-known Windows variables
//! to rine's Linux drive layout, hung off rine's state root —
//! `~/.rine/drives/c` by default, under the scratch root when one names it
//! (issue #49).
//!
//! The store is case-insensitive on variable names, matching Windows
//! behaviour. It is safe to call from any thread (protected by a mutex).
//!
//! A session's environment control (issue #68, roadmap R7d) answers the
//! kernel32 environment APIs through the two knobs below: the entries the
//! session injects, and the host variables it names. A run that publishes
//! neither knob reads the store's seeded Windows variables alone, which is
//! the environment the existing lanes read.

use std::collections::HashMap;
use std::sync::Mutex;

/// A `;`-separated list naming the entries a session injects into the
/// guest's environment. The launchers write the names here and the values
/// into their own environment. The environment runtime reads both when it
/// seeds the guest store, so the kernel32 environment APIs answer the
/// session's injections (issue #68, roadmap R7d). A name that holds a `;`
/// reaches no knob.
pub const GUEST_ENV_INJECTED_ENV: &str = "RINE_GUEST_ENV_INJECTED";

/// A `;`-separated list naming the host variables that reach the guest's
/// environment view. A host variable the session does not name hides from
/// the guest's environment APIs, while the launcher keeps every variable it
/// needs to resolve providers and load the guest (issue #68, roadmap R7d). A
/// name that holds a `;` reaches no knob.
pub const GUEST_ENV_HOST_ALLOWLIST_ENV: &str = "RINE_GUEST_ENV_HOST_ALLOWLIST";

/// Reads one knob back as the list of names it carries.
pub fn guest_env_knob_names(knob: &str) -> Vec<String> {
    std::env::var(knob)
        .unwrap_or_default()
        .split(';')
        .filter(|name| !name.is_empty())
        .map(String::from)
        .collect()
}

/// Publishes `names` on a knob, extending the names the launcher already
/// wrote there. An x86 session writes its names before handing the run to
/// the helper runtime, and the helper adds its config file's names beside
/// them.
pub fn publish_guest_env_names(knob: &str, names: impl IntoIterator<Item = impl Into<String>>) {
    let mut all = guest_env_knob_names(knob);
    all.extend(
        names
            .into_iter()
            .map(Into::into)
            .filter(|name: &String| !name.is_empty() && !name.contains(';')),
    );
    // SAFETY: the launchers publish before PE entry, while the runtime is
    // still single-threaded — the same rule every `set_var` spelling in the
    // launchers documents.
    unsafe { std::env::set_var(knob, all.join(";")) };
}

struct EnvStore {
    vars: HashMap<String, String>,
}

impl EnvStore {
    fn new() -> Self {
        let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
        // The drive root hangs off rine's state root, wherever `RINE_STATE_DIR`
        // moves it: the filesystem translator maps `C:` onto the same root, so
        // a scratch-root run keeps its drive state under the scratch root too
        // (issue #49).
        let drive_dir = rine_types::config::drives_root().join("c");
        let drive_root = drive_dir.display();

        let mut vars = HashMap::new();

        vars.insert("SYSTEMROOT".into(), format!("{drive_root}/Windows"));
        vars.insert("WINDIR".into(), format!("{drive_root}/Windows"));
        vars.insert("SYSTEMDRIVE".into(), "C:".into());
        vars.insert("PROGRAMFILES".into(), format!("{drive_root}/Program Files"));
        vars.insert(
            "PROGRAMFILES(X86)".into(),
            format!("{drive_root}/Program Files (x86)"),
        );
        vars.insert(
            "COMMONPROGRAMFILES".into(),
            format!("{drive_root}/Program Files/Common Files"),
        );
        vars.insert("PROGRAMDATA".into(), format!("{drive_root}/ProgramData"));
        vars.insert("USERPROFILE".into(), format!("{drive_root}/Users/{user}"));
        vars.insert("HOMEDRIVE".into(), "C:".into());
        vars.insert("HOMEPATH".into(), format!("\\Users\\{user}"));
        vars.insert(
            "APPDATA".into(),
            format!("{drive_root}/Users/{user}/AppData/Roaming"),
        );
        vars.insert(
            "LOCALAPPDATA".into(),
            format!("{drive_root}/Users/{user}/AppData/Local"),
        );
        vars.insert(
            "TEMP".into(),
            format!("{drive_root}/Users/{user}/AppData/Local/Temp"),
        );
        vars.insert(
            "TMP".into(),
            format!("{drive_root}/Users/{user}/AppData/Local/Temp"),
        );
        vars.insert("USERNAME".into(), user);
        vars.insert("COMPUTERNAME".into(), "RINE".into());
        vars.insert(
            "COMSPEC".into(),
            format!("{drive_root}/Windows/System32/cmd.exe"),
        );
        vars.insert("OS".into(), "Windows_NT".into());
        vars.insert("PATHEXT".into(), ".COM;.EXE;.BAT;.CMD".into());
        vars.insert("NUMBER_OF_PROCESSORS".into(), num_cpus().to_string());
        vars.insert("PROCESSOR_ARCHITECTURE".into(), "AMD64".into());

        vars.insert(
            "PATH".into(),
            format!(
                "{drive_root}/Windows/System32;\
                 {drive_root}/Windows;\
                 {drive_root}/Windows/System32/Wbem"
            ),
        );

        // The canonical-environment manifest (issue #54) pins the locale
        // the guest reads as its `LANG` variable. The launcher validated
        // the manifest at startup and failed the run on a malformed knob,
        // so a store that re-parses the knob and chokes just seeds nothing.
        let pinned_locale = rine_types::canonical_env::canonical_environment_from_environment()
            .map(|manifest| manifest.locale().map(str::to_owned))
            .ok()
            .flatten();
        if let Some(locale) = pinned_locale {
            vars.insert("LANG".into(), locale);
        }

        // The session's environment control (issue #68, roadmap R7d) answers
        // the kernel32 environment implementations. The host allowlist names
        // the host variables that cross; the launcher keeps the rest out of
        // the guest's view. A run that names no host variables keeps today's
        // store, seeded by the Windows variables above. The entries the
        // session injects — its `with_injected_env` inputs and the config
        // file's `[environment]` section — land last, so they win over a
        // seeded Windows variable and a host variable alike.
        let mut seed = |names: Vec<String>| {
            for name in names {
                if let Ok(value) = std::env::var(&name) {
                    vars.insert(name.to_ascii_uppercase(), value);
                }
            }
        };
        seed(guest_env_knob_names(GUEST_ENV_HOST_ALLOWLIST_ENV));
        seed(guest_env_knob_names(GUEST_ENV_INJECTED_ENV));

        Self { vars }
    }
}

fn num_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// The run's environment store: the Windows variables the store seeds,
/// plus the host variables the launcher allowlists and the entries the
/// session injects (issue #68).
///
/// Owner: the environment runtime, which the `GetEnvironment*`/
/// `SetEnvironment*` APIs answer from. It addresses no handle space: the
/// store maps names to values. The run's session state bundle owns the
/// store (issue #92, roadmap R10e), so a second attempt in one process
/// seeds its own store from the drive root, the canonical locale and the
/// knobs the session published, and answers its own environment block.
/// An image the host never installs a run for keeps today's process-wide
/// store.
fn env_store() -> &'static Mutex<EnvStore> {
    rine_types::session_state::state_cell(|| Mutex::new(EnvStore::new()))
}

/// Retrieve a Windows environment variable (case-insensitive).
///
/// Returns `None` if the variable is not set.
pub fn get_var(name: &str) -> Option<String> {
    let store = env_store().lock().unwrap();
    store.vars.get(&name.to_ascii_uppercase()).cloned()
}

/// Set a Windows environment variable (case-insensitive key).
///
/// If `value` is `None` the variable is removed (matching
/// `SetEnvironmentVariable` semantics when `lpValue` is NULL).
pub fn set_var(name: &str, value: Option<&str>) {
    let mut store = env_store().lock().unwrap();
    let key = name.to_ascii_uppercase();
    match value {
        Some(v) => {
            store.vars.insert(key, v.to_string());
        }
        None => {
            store.vars.remove(&key);
        }
    }
}

/// Expand `%VAR%` references in `src`.
///
/// Unrecognised variables are left as-is (including the `%` delimiters),
/// matching Windows `ExpandEnvironmentStrings` behaviour.
pub fn expand_vars(src: &str) -> String {
    let store = env_store().lock().unwrap();
    let mut result = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '%' {
            let mut var_name = String::new();
            let mut found_close = false;
            for inner in chars.by_ref() {
                if inner == '%' {
                    found_close = true;
                    break;
                }
                var_name.push(inner);
            }
            if found_close && !var_name.is_empty() {
                if let Some(val) = store.vars.get(&var_name.to_ascii_uppercase()) {
                    result.push_str(val);
                } else {
                    result.push('%');
                    result.push_str(&var_name);
                    result.push('%');
                }
            } else {
                result.push('%');
                result.push_str(&var_name);
            }
        } else {
            result.push(c);
        }
    }

    result
}

/// Build a Windows-style environment block (null-separated, double-null
/// terminated) as ANSI bytes.
pub fn build_ansi_block() -> Vec<u8> {
    let store = env_store().lock().unwrap();
    let mut block = Vec::new();
    let mut sorted: Vec<_> = store.vars.iter().collect();
    sorted.sort_by_key(|(k, _)| k.to_ascii_uppercase());
    for (k, v) in sorted {
        block.extend_from_slice(k.as_bytes());
        block.push(b'=');
        block.extend_from_slice(v.as_bytes());
        block.push(0);
    }
    block.push(0);
    block
}

/// Build a Windows-style environment block encoded as UTF-16LE.
pub fn build_wide_block() -> Vec<u16> {
    let store = env_store().lock().unwrap();
    let mut block = Vec::new();
    let mut sorted: Vec<_> = store.vars.iter().collect();
    sorted.sort_by_key(|(k, _)| k.to_ascii_uppercase());
    for (k, v) in sorted {
        let entry = format!("{k}={v}");
        block.extend(entry.encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    use serial_test::serial;

    use super::*;

    fn fresh_store() -> EnvStore {
        EnvStore::new()
    }

    #[test]
    fn default_vars_populated() {
        let s = fresh_store();
        assert!(s.vars.contains_key("SYSTEMROOT"));
        assert!(s.vars.contains_key("USERPROFILE"));
        assert!(s.vars.contains_key("TEMP"));
        assert!(s.vars.contains_key("OS"));
        assert_eq!(s.vars.get("OS").unwrap(), "Windows_NT");
    }

    // SAFETY of the `set_var`/`remove_var` calls: the locale knob is read
    // only by these tests and the seeding store, never concurrently.
    #[test]
    #[serial(canonical_locale_knob)]
    fn no_canonical_locale_knobs_seed_no_lang_variable() {
        unsafe { std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_LOCALE) };
        let s = fresh_store();
        assert!(
            !s.vars.contains_key("LANG"),
            "no knob, no variable: today's default, unchanged"
        );
    }

    #[test]
    #[serial(canonical_locale_knob)]
    fn a_pinned_canonical_locale_seeds_the_guest_lang_variable() {
        unsafe {
            std::env::set_var(
                rine_types::canonical_env::ENV_CANONICAL_LOCALE,
                "ja_JP.UTF-8",
            );
        }
        let s = fresh_store();
        unsafe { std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_LOCALE) };
        assert_eq!(s.vars.get("LANG").map(String::as_str), Some("ja-JP"));
    }

    #[test]
    #[serial(canonical_locale_knob)]
    fn a_malformed_canonical_locale_knob_keeps_todays_default() {
        unsafe { std::env::set_var(rine_types::canonical_env::ENV_CANONICAL_LOCALE, "!@#") };
        let s = fresh_store();
        unsafe { std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_LOCALE) };
        assert!(!s.vars.contains_key("LANG"));
    }

    // ── the session's guest-environment control (issue #68) ──────────

    // SAFETY of the knob set_var/remove_var calls: the `guest_env_knobs`
    // serial group holds every test that mutates the shared knobs.
    fn with_knobs(injected: Option<&str>, allowlist: Option<&str>, run: impl FnOnce()) {
        unsafe {
            match (injected, allowlist) {
                (Some(injected), Some(allowlist)) => {
                    std::env::set_var(GUEST_ENV_INJECTED_ENV, injected);
                    std::env::set_var(GUEST_ENV_HOST_ALLOWLIST_ENV, allowlist);
                }
                (Some(injected), None) => std::env::set_var(GUEST_ENV_INJECTED_ENV, injected),
                (None, Some(allowlist)) => {
                    std::env::set_var(GUEST_ENV_HOST_ALLOWLIST_ENV, allowlist)
                }
                (None, None) => {}
            }
        }
        run();
        unsafe {
            std::env::remove_var(GUEST_ENV_INJECTED_ENV);
            std::env::remove_var(GUEST_ENV_HOST_ALLOWLIST_ENV);
        }
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn no_published_names_answer_the_seeded_store() {
        with_knobs(None, None, || {
            let s = fresh_store();
            assert_eq!(s.vars.get("OS").unwrap(), "Windows_NT");
            assert!(
                !s.vars.contains_key("RINE_HOST_NEVER_LISTED"),
                "a launcher variable hides from a store that no session controls"
            );
        });
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn a_host_allowlist_answers_the_named_variable_and_hides_the_rest() {
        unsafe {
            std::env::set_var("RINE_HOST_ALLOWED", "visible-host");
            std::env::set_var("RINE_HOST_HIDDEN", "secret-host");
        }
        with_knobs(None, Some("RINE_HOST_ALLOWED"), || {
            let s = fresh_store();
            assert_eq!(
                s.vars.get("RINE_HOST_ALLOWED").map(String::as_str),
                Some("visible-host"),
                "a host variable the run names crosses into the guest's view"
            );
            assert!(
                !s.vars.contains_key("RINE_HOST_HIDDEN"),
                "a host variable the run does not name hides from the guest's view"
            );
        });
        unsafe {
            std::env::remove_var("RINE_HOST_ALLOWED");
            std::env::remove_var("RINE_HOST_HIDDEN");
        }
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn a_named_allowlist_leaves_the_launcher_variables_out_of_the_guest_view() {
        // A session that names only its own lane variable hides the
        // launcher's provider-resolution knobs from the guest.
        unsafe { std::env::set_var("RINE_PLUGIN_DIR", "/plugins") };
        with_knobs(None, Some("RINE_HOST_ALLOWED"), || {
            let s = fresh_store();
            assert!(
                !s.vars.contains_key("RINE_PLUGIN_DIR"),
                "the launcher keeps its plugin directory while the guest never sees it"
            );
        });
        unsafe { std::env::remove_var("RINE_PLUGIN_DIR") };
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn an_injected_entry_reaches_the_guest_environment_apis() {
        unsafe { std::env::set_var("RINE_LANE_INJECTED", "from-session") };
        with_knobs(Some("RINE_LANE_INJECTED"), None, || {
            let s = fresh_store();
            assert_eq!(
                s.vars.get("RINE_LANE_INJECTED").map(String::as_str),
                Some("from-session"),
                "the session injection answers the GetEnvironmentVariable lane"
            );
        });
        unsafe { std::env::remove_var("RINE_LANE_INJECTED") };
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn an_injected_entry_wins_the_same_name_against_the_seeded_store() {
        unsafe { std::env::set_var("SYSTEMROOT", "D:\\CustomWindows") };
        with_knobs(Some("SYSTEMROOT"), None, || {
            let s = fresh_store();
            assert_eq!(
                s.vars.get("SYSTEMROOT").map(String::as_str),
                Some("D:\\CustomWindows"),
                "the session input wins over the store's seeded Windows variable"
            );
        });
        unsafe { std::env::remove_var("SYSTEMROOT") };
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn a_host_variable_the_run_names_seeds_over_its_windows_default() {
        // WINDIR is the store's own seeded name, so the drive-rooted path
        // every sibling store test seeds is observable.
        let drive_root = rine_types::config::drives_root().join("c");
        let seed = format!("{}/Windows", drive_root.display());
        assert_eq!(
            fresh_store().vars.get("WINDIR").map(String::as_str),
            Some(seed.as_str())
        );
        unsafe { std::env::set_var("WINDIR", "D:\\ask-why") };
        with_knobs(None, Some("WINDIR"), || {
            let s = fresh_store();
            assert_eq!(
                s.vars.get("WINDIR").map(String::as_str),
                Some("D:\\ask-why"),
                "a host variable the run names crosses, seeding over the store's Windows default"
            );
        });
        unsafe { std::env::remove_var("WINDIR") };
    }

    #[test]
    #[serial(guest_env_knobs)]
    fn published_names_extend_the_knob_a_parent_launcher_left_behind() {
        // The x86 helper runtime inherits the session's names, then adds
        // its config environment names beside them.
        let knob = "RINE_GUEST_ENV_TEST_APPEND";
        unsafe { std::env::set_var(knob, "SESSION.FIRST") };
        publish_guest_env_names(knob, ["CONFIG.SECOND".to_string()]);
        assert_eq!(
            guest_env_knob_names(knob),
            ["SESSION.FIRST", "CONFIG.SECOND"]
        );
        unsafe { std::env::remove_var(knob) };
    }

    #[test]
    fn get_set_delete() {
        let name = "RINE_TEST_ENV_18374";
        assert!(get_var(name).is_none());
        set_var(name, Some("hello"));
        assert_eq!(get_var(name).unwrap(), "hello");
        assert_eq!(get_var("rine_test_env_18374").unwrap(), "hello");
        set_var(name, None);
        assert!(get_var(name).is_none());
    }

    #[test]
    fn expand_known_var() {
        set_var("RINE_EXP_A", Some("replaced"));
        let result = expand_vars("prefix_%RINE_EXP_A%_suffix");
        assert_eq!(result, "prefix_replaced_suffix");
        set_var("RINE_EXP_A", None);
    }

    #[test]
    fn expand_unknown_preserved() {
        let result = expand_vars("%NONEXISTENT_XYZ_42%");
        assert_eq!(result, "%NONEXISTENT_XYZ_42%");
    }

    #[test]
    fn expand_empty_percent_pair() {
        let result = expand_vars("100%%");
        assert_eq!(result, "100%");
    }

    #[test]
    fn expand_lone_percent() {
        let result = expand_vars("50% off");
        assert_eq!(result, "50% off");
    }

    #[test]
    fn expand_multiple_vars() {
        set_var("RINE_M1", Some("X"));
        set_var("RINE_M2", Some("Y"));
        let result = expand_vars("%RINE_M1%-%RINE_M2%");
        assert_eq!(result, "X-Y");
        set_var("RINE_M1", None);
        set_var("RINE_M2", None);
    }

    #[test]
    fn ansi_block_double_null() {
        let block = build_ansi_block();
        assert!(block.len() >= 2);
        assert_eq!(block[block.len() - 1], 0);
        assert_eq!(block[block.len() - 2], 0);
    }

    #[test]
    fn wide_block_double_null() {
        let block = build_wide_block();
        assert!(block.len() >= 2);
        assert_eq!(block[block.len() - 1], 0);
        assert_eq!(block[block.len() - 2], 0);
    }
}
