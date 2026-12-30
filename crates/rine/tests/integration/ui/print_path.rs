use rine_channel::DevEvent;

use crate::common::{api_calls, assert_run, run_captured};

#[test]
fn print_path_fixture_answers_its_contracts() {
    // Issue #126's export set, exercised without a Microsoft binary: the
    // page setup dialog answers its accepted convention with stock
    // printer handles, and the stub printer's device context carries a
    // record the print path measures and closes. The values the metrics
    // carry depend on the host's fonts, so the fixture asserts them
    // internally and just reports its contract lines here.
    assert_run(
        "print_path",
        0,
        "PASS: PageSetupDlgA answers the accepted dialog\n\
         PASS: the accepted dialog seeds stock DEVMODE and DEVNAMES handles\n\
         PASS: hDevMode locks to a DEVMODE block\n\
         PASS: the DEVNAMES header aims at one device name\n\
         PASS: CreateDCA answers a registered device context\n\
         PASS: the stock handles unlock\n\
         PASS: device queries answer the zero a missing device answers\n\
         PASS: GetTextMetricsA answers from the stub printer's record\n\
         PASS: SelectObject takes the print path's font\n\
         PASS: DeleteDC closes the stub printer's record\n\
         PASS: the closed device context answers the documented failure\n\
         PASS: the stock handles free through the global heap seam\n\
         All print path tests passed",
    );
}

#[test]
fn print_path_reaches_answered_events_for_the_page_setup_and_metrics() {
    // Issue #126's acceptance seam: the print path reaches an answered
    // GetTextMetricsA ApiCall dev event, past an answered PageSetupDlgA
    // and CreateDCA, so a run's dev stream shows the grid sizing the
    // notepad print path drives.
    let capture = run_captured("print_path");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the print path fixture runs clean over the dev socket\nstderr:\n{}",
        capture.stderr_text
    );

    let page_setup = api_calls(&capture.events, "comdlg32.dll", "PageSetupDlgA");
    assert!(
        !page_setup.is_empty(),
        "the print path answers its PageSetupDlgA event"
    );
    let DevEvent::ApiCall { maturity, .. } = page_setup[0] else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "partial");

    let create_dc = api_calls(&capture.events, "gdi32.dll", "CreateDCA");
    assert!(
        !create_dc.is_empty(),
        "the print path answers its CreateDCA event"
    );

    let metrics = api_calls(&capture.events, "gdi32.dll", "GetTextMetricsA");
    assert!(
        !metrics.is_empty(),
        "the print path reaches the answered GetTextMetricsA event of its grid sizing"
    );
}
