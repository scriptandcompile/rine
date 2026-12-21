//! Process-wide Windows environment variable store.
//!
//! Windows PE executables reference variables like `%USERPROFILE%`,
//! `%TEMP%`, `%SYSTEMROOT%`, etc. This module maintains a global store
//! seeded with sensible defaults that map well-known Windows variables
//! to rine's Linux drive layout, hung off rine's state root —
//! `~/.rine/drives/c` by default, under the scratch root when one names it
//! (issue #49).
//!
//! The store is case-insensitive on variable names, matching Windows
//! behaviour. It is safe to call from any thread (protected by a mutex).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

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

        Self { vars }
    }
}

fn num_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

static ENV: LazyLock<Mutex<EnvStore>> = LazyLock::new(|| Mutex::new(EnvStore::new()));

/// Retrieve a Windows environment variable (case-insensitive).
///
/// Returns `None` if the variable is not set.
pub fn get_var(name: &str) -> Option<String> {
    let store = ENV.lock().unwrap();
    store.vars.get(&name.to_ascii_uppercase()).cloned()
}

/// Set a Windows environment variable (case-insensitive key).
///
/// If `value` is `None` the variable is removed (matching
/// `SetEnvironmentVariable` semantics when `lpValue` is NULL).
pub fn set_var(name: &str, value: Option<&str>) {
    let mut store = ENV.lock().unwrap();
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
    let store = ENV.lock().unwrap();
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
    let store = ENV.lock().unwrap();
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
    let store = ENV.lock().unwrap();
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
