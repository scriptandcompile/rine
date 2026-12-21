// Issue #54: the canonical-environment knobs pin what the guest reads for
// its OS build, locale, and code page. The process seam spawns the built
// launcher against a fixture with the knobs in its environment; the fixture
// reads the registry defaults and the guest environment, so the assertions
// land on the guest-visible end.

use crate::common::{fixture, fixture_arch, run_rine_with_env, x86_helper};

/// The knobs are gate-checked once, the way the other hermetic lanes do it:
/// an x86 run needs the helper runtime, which also validates the knobs.
fn require_helper_on_x86() {
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the canonical-env lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }
}

#[test]
fn canonical_knobs_pin_the_guest_build_locale_and_code_page() {
    require_helper_on_x86();

    let output = run_rine_with_env(
        &fixture("canonical_env"),
        &[],
        &[
            ("RINE_CANONICAL_OS_BUILD", "22631"),
            ("RINE_CANONICAL_LOCALE", "fr_FR.UTF-8"),
            ("RINE_CANONICAL_CODE_PAGE", "1252"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "pinned knobs must run the guest: {stderr}"
    );
    assert!(stdout.contains("build: 22631"), "{stdout}");
    assert!(stdout.contains("buildnum: 22631"), "{stdout}");
    assert!(stdout.contains("acp: 1252"), "{stdout}");
    assert!(stdout.contains("lang: fr-FR"), "{stdout}");
}

#[test]
fn with_no_knobs_the_guest_reads_todays_defaults() {
    require_helper_on_x86();

    let output = run_rine_with_env(&fixture("canonical_env"), &[], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "a knob-free run must still run the guest: {stderr}"
    );
    assert!(stdout.contains("build: 19045"), "{stdout}");
    assert!(stdout.contains("buildnum: 19045"), "{stdout}");
    assert!(stdout.contains("acp: 1252"), "{stdout}");
    assert!(stdout.contains("lang: absent"), "{stdout}");
}

#[test]
fn a_malformed_canonical_knob_names_its_variable_and_never_reaches_the_guest() {
    require_helper_on_x86();

    for (variable, value) in [
        ("RINE_CANONICAL_OS_BUILD", "not a build"),
        ("RINE_CANONICAL_LOCALE", "!@#"),
        ("RINE_CANONICAL_CODE_PAGE", "not-a-page"),
        ("RINE_CANONICAL_CODE_PAGE", "0"),
        ("RINE_CANONICAL_OS_BUILD", ""),
    ] {
        let output = run_rine_with_env(&fixture("canonical_env"), &[], &[(variable, value)]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            !output.status.success(),
            "{variable}={value} must fail the run: {stdout}"
        );
        assert!(
            stderr.contains(variable),
            "the diagnostic for {variable}={value} names no variable: {stderr}"
        );
        assert!(
            !stdout.contains("canonical_env: ok"),
            "the guest ran although {variable}={value} failed: {stdout}"
        );
    }
}

#[test]
fn a_locale_and_code_page_that_contradict_name_both_variables() {
    require_helper_on_x86();

    let output = run_rine_with_env(
        &fixture("canonical_env"),
        &[],
        &[
            ("RINE_CANONICAL_LOCALE", "ja-JP"),
            ("RINE_CANONICAL_CODE_PAGE", "1252"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "contradictory knobs must fail the run: {stdout}"
    );
    assert!(stderr.contains("RINE_CANONICAL_CODE_PAGE"), "{stderr}");
    assert!(stderr.contains("RINE_CANONICAL_LOCALE"), "{stderr}");
    assert!(
        !stdout.contains("canonical_env: ok"),
        "the guest ran although the knobs contradicted: {stdout}"
    );
}

#[test]
fn a_pinned_locale_paired_with_its_own_code_page_stands() {
    // This lane pairs ja-JP with 932 because the locale names 932 as its
    // ANSI default: the run proceeds when the two knobs agree, and the
    // pinned page reaches the guest as usual.
    require_helper_on_x86();

    let output = run_rine_with_env(
        &fixture("canonical_env"),
        &[],
        &[
            ("RINE_CANONICAL_LOCALE", "ja_JP"),
            ("RINE_CANONICAL_CODE_PAGE", "932"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("acp: 932"), "{stdout}");
    assert!(stdout.contains("lang: ja-JP"), "{stdout}");
}
