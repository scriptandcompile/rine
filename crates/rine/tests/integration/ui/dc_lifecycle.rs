use crate::common::assert_run;

#[test]
fn dc_lifecycle_cycles_create_draw_destroy_recreate() {
    // The fixture prints every contract line and exits non-zero on the
    // first failure; both arches run it through the loader.
    let expected = "\
PASS: GetTextMetricsA echoes the guest's own CreateFontW record
PASS: cycle one drew through window, memory, and paint DCs
PASS: GetTextMetricsA answers the selected font and the default UI face
PASS: released and foreign handles report documented failures
PASS: drawing after ReleaseDC fails with ERROR_INVALID_HANDLE
PASS: cycle two drew and destroyed exactly like cycle one
All device-context lifecycle tests passed";
    assert_run("dc_lifecycle", 0, expected);
}
