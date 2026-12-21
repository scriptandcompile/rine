//! The canonical-environment manifest: three knobs that pin what a guest
//! reads for its OS build, locale, and code page.
//!
//! A run pins one canonical environment by naming the variables below in
//! its process environment. The launcher validates the manifest at startup,
//! and a malformed or contradictory knob fails the run with a diagnostic
//! naming the offending variable. The registry runtime seeds the pinned
//! build and code page into the registry defaults, and the environment
//! runtime seeds the pinned locale into the guest's `LANG` variable; with
//! no knob set, every default is today's value, unchanged. The manifest
//! travels from the `golden-harness` branch's canonical-environment probe
//! (issue #54), less the theme-harness fields that stay on the branch.

use std::env;

use thiserror::Error;

/// Pins the build number the guest reads from the registry's
/// `CurrentBuild` and `CurrentBuildNumber` values.
pub const ENV_CANONICAL_OS_BUILD: &str = "RINE_CANONICAL_OS_BUILD";

/// Pins the locale tag the guest reads as its `LANG` environment variable.
pub const ENV_CANONICAL_LOCALE: &str = "RINE_CANONICAL_LOCALE";

/// Pins the ANSI code page the guest reads from the registry's `ACP`
/// value.
pub const ENV_CANONICAL_CODE_PAGE: &str = "RINE_CANONICAL_CODE_PAGE";

/// The canonical knobs a run names, each optional. An unset knob keeps
/// today's default: the version default build, no guest `LANG` variable,
/// and the registry's default ANSI code page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CanonicalEnvironmentManifest {
    os_build: Option<String>,
    locale: Option<String>,
    code_page: Option<u32>,
}

impl CanonicalEnvironmentManifest {
    /// The pinned build number, when a knob pins one. The registry runtime
    /// keeps the version default otherwise.
    pub fn os_build(&self) -> Option<&str> {
        self.os_build.as_deref()
    }

    /// The pinned locale tag, when a knob pins one. The environment
    /// runtime seeds no `LANG` variable otherwise.
    pub fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }

    /// The pinned ANSI code page, when a knob pins one. The registry
    /// runtime keeps the `ACP` default otherwise.
    pub fn code_page(&self) -> Option<u32> {
        self.code_page
    }
}

/// A canonical knob that names no environment: malformed on its own, or
/// contradictory beside the other knobs. Every diagnostic names the
/// offending variable.
#[derive(Debug, Error)]
pub enum CanonicalEnvironmentError {
    #[error("{variable} is malformed: {reason}; it must name the {expected}")]
    Malformed {
        variable: &'static str,
        reason: String,
        expected: &'static str,
    },
    #[error("{variable} contradicts {other_variable}: {detail}")]
    Contradictory {
        variable: &'static str,
        other_variable: &'static str,
        detail: String,
    },
}

fn malformed(
    variable: &'static str,
    value: &str,
    expected: &'static str,
) -> CanonicalEnvironmentError {
    CanonicalEnvironmentError::Malformed {
        variable,
        reason: format!("holds {value:?}"),
        expected,
    }
}

/// Reads the canonical knobs from this process's environment and validates
/// them together: each knob parses, and a pinned locale agrees with a
/// pinned code page when both are pinned.
pub fn canonical_environment_from_environment()
-> Result<CanonicalEnvironmentManifest, CanonicalEnvironmentError> {
    let os_build = read_knob(ENV_CANONICAL_OS_BUILD, parse_os_build)?;
    let locale = read_knob(ENV_CANONICAL_LOCALE, parse_locale)?;
    let code_page = read_knob(ENV_CANONICAL_CODE_PAGE, parse_code_page)?;

    let manifest = CanonicalEnvironmentManifest {
        os_build,
        locale,
        code_page,
    };
    check_paired_locale_and_code_page(&manifest)?;
    Ok(manifest)
}

/// Reads one canonical knob and parses it: the value names when the
/// variable stands, and a knob the environment omits pins nothing.
fn read_knob<T>(
    name: &'static str,
    parse: fn(&str) -> Result<T, CanonicalEnvironmentError>,
) -> Result<Option<T>, CanonicalEnvironmentError> {
    match env::var(name) {
        Ok(value) => parse(&value).map(Some),
        Err(_) => Ok(None),
    }
}

fn parse_os_build(value: &str) -> Result<String, CanonicalEnvironmentError> {
    let trimmed = value.trim();
    // A build names as digits, with dots and dashes joining the parts of
    // an update build (`22631.2361`) or a preview ring (`25992.1001-canary`).
    // A word standing on its own pins no build, and a build starts with one.
    let pinned = trimmed.starts_with(|c: char| c.is_ascii_digit())
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if pinned {
        Ok(trimmed.to_owned())
    } else {
        Err(malformed(
            ENV_CANONICAL_OS_BUILD,
            value,
            "build number like 19045",
        ))
    }
}

/// A locale tag normalizes the way the golden-harness probe did: a charset
/// suffix (`.UTF-8`) and a modifier (`@euro`) fall away, and `_` becomes
/// `-`. The tag left standing must look like a Win32 locale name.
fn parse_locale(value: &str) -> Result<String, CanonicalEnvironmentError> {
    let trimmed = value.trim();
    let without_charset = trimmed.split('.').next().unwrap_or(trimmed);
    let without_modifier = without_charset.split('@').next().unwrap_or(without_charset);
    let tag = without_modifier.replace('_', "-");

    let tagged = matches!(tag.as_str(), "C" | "POSIX") || is_locale_tag(&tag);
    if tagged {
        Ok(tag)
    } else {
        Err(malformed(
            ENV_CANONICAL_LOCALE,
            value,
            "locale tag like en-US",
        ))
    }
}

fn is_locale_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let Some(language) = parts.next() else {
        return false;
    };
    if language.len() < 2 || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    parts.all(|part| {
        !part.is_empty() && part.len() <= 8 && part.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

fn parse_code_page(value: &str) -> Result<u32, CanonicalEnvironmentError> {
    let parsed = value.trim().parse::<u32>().ok().filter(|page| *page > 0);
    parsed.ok_or_else(|| malformed(ENV_CANONICAL_CODE_PAGE, value, "code page number like 1252"))
}

/// A pinned locale names the code page its language defaults to; pinning
/// a different code page beside it contradicts the locale. Unknown locale
/// families name no default and never contradict a pinned page.
fn check_paired_locale_and_code_page(
    manifest: &CanonicalEnvironmentManifest,
) -> Result<(), CanonicalEnvironmentError> {
    let (Some(locale), Some(code_page)) = (manifest.locale(), manifest.code_page()) else {
        return Ok(());
    };

    let Some(expected) = default_code_page_for_locale(locale) else {
        return Ok(());
    };
    if code_page == expected {
        return Ok(());
    }

    Err(CanonicalEnvironmentError::Contradictory {
        variable: ENV_CANONICAL_CODE_PAGE,
        other_variable: ENV_CANONICAL_LOCALE,
        detail: format!("locale {locale} names ANSI code page {expected}, not {code_page}"),
    })
}

fn default_code_page_for_locale(locale: &str) -> Option<u32> {
    let (language, region) = locale.split_once('-').unwrap_or((locale, ""));
    match (
        language.to_ascii_lowercase().as_str(),
        region.to_ascii_uppercase().as_str(),
    ) {
        ("ja", _) => Some(932),
        ("ko", _) => Some(949),
        ("zh", "CN" | "SG" | "MY") => Some(936),
        ("zh", "TW" | "HK" | "MO") => Some(950),
        ("ru", _) => Some(1251),
        ("th", _) => Some(874),
        ("tr", _) => Some(1254),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    // Tests here mutate the process environment, the knobs' own channel,
    // and serialize under one `serial_test` group so one test's knobs
    // cannot leak into another's read. Every test clears the three
    // variables on the way out so a later test reads exactly what it sets.
    fn pin_knobs(build: Option<&str>, locale: Option<&str>, code_page: Option<&str>) {
        set_or_remove(ENV_CANONICAL_OS_BUILD, build);
        set_or_remove(ENV_CANONICAL_LOCALE, locale);
        set_or_remove(ENV_CANONICAL_CODE_PAGE, code_page);
    }

    fn set_or_remove(name: &str, value: Option<&str>) {
        // SAFETY: the canonical knobs are read only by this module's tests
        // and the seeding runtimes', never concurrently; `env::set_var` is
        // `unsafe` from edition 2024 on for exactly that contract.
        unsafe {
            match value {
                Some(value) => env::set_var(name, value),
                None => env::remove_var(name),
            }
        }
    }

    #[test]
    #[serial(canonical_env_knobs)]
    fn no_knobs_pins_nothing() {
        pin_knobs(None, None, None);
        let manifest = canonical_environment_from_environment().unwrap();
        assert_eq!(manifest, CanonicalEnvironmentManifest::default());
    }

    #[test]
    #[serial(canonical_env_knobs)]
    fn each_knob_pins_its_value() {
        pin_knobs(Some("22631"), Some("de_DE.UTF-8"), Some("1252"));
        let manifest = canonical_environment_from_environment().unwrap();
        assert_eq!(manifest.os_build(), Some("22631"));
        assert_eq!(manifest.locale(), Some("de-DE"));
        assert_eq!(manifest.code_page(), Some(1252));
        pin_knobs(None, None, None);
    }

    #[test]
    #[serial(canonical_env_knobs)]
    fn a_malformed_knob_names_its_variable() {
        #[allow(clippy::type_complexity)]
        let cases: &[((Option<&str>, Option<&str>, Option<&str>), &str)] = &[
            ((Some("not a build"), None, None), ENV_CANONICAL_OS_BUILD),
            ((Some("banana"), None, None), ENV_CANONICAL_OS_BUILD),
            ((None, Some("!@#"), None), ENV_CANONICAL_LOCALE),
            ((None, None, Some("not-a-page")), ENV_CANONICAL_CODE_PAGE),
            ((None, None, Some("0")), ENV_CANONICAL_CODE_PAGE),
            ((Some(""), None, None), ENV_CANONICAL_OS_BUILD),
        ];
        for ((build, locale, code_page), variable) in cases {
            pin_knobs(*build, *locale, *code_page);
            let error = canonical_environment_from_environment()
                .expect_err("a malformed knob must fail the run");
            assert!(
                error.to_string().contains(variable),
                "diagnostic {error} names no {variable}"
            );
        }
        pin_knobs(None, None, None);
    }

    #[test]
    fn locale_normalizes_to_a_tag() {
        for (spelling, pinned) in [
            ("en_US.UTF-8", "en-US"),
            ("de_DE@euro", "de-DE"),
            ("ja-JP", "ja-JP"),
            ("zh_CN", "zh-CN"),
            ("C", "C"),
        ] {
            assert_eq!(parse_locale(spelling).unwrap(), pinned);
        }
    }

    #[test]
    #[serial(canonical_env_knobs)]
    fn a_pinned_locale_and_conflicting_code_page_contradict() {
        pin_knobs(None, Some("ja_JP"), Some("1252"));
        let error =
            canonical_environment_from_environment().expect_err("contradictory knobs must fail");
        assert!(matches!(
            error,
            CanonicalEnvironmentError::Contradictory { .. }
        ));
        let detail = error.to_string();
        assert!(detail.contains(ENV_CANONICAL_CODE_PAGE), "{detail}");
        assert!(detail.contains(ENV_CANONICAL_LOCALE), "{detail}");
        pin_knobs(None, None, None);
    }

    #[test]
    #[serial(canonical_env_knobs)]
    fn a_pinned_locale_agreeing_with_its_code_page_stands() {
        pin_knobs(None, Some("ja-JP"), Some("932"));
        assert!(canonical_environment_from_environment().is_ok());
        pin_knobs(None, Some("en-GB"), Some("1252"));
        assert!(canonical_environment_from_environment().is_ok());
        pin_knobs(None, None, None);
    }

    #[test]
    #[serial(canonical_env_knobs)]
    fn a_knob_alone_needs_no_partner_to_agree() {
        pin_knobs(None, Some("ja-JP"), None);
        assert!(canonical_environment_from_environment().is_ok());
        pin_knobs(None, None, Some("932"));
        assert!(canonical_environment_from_environment().is_ok());
        pin_knobs(None, None, None);
    }
}
