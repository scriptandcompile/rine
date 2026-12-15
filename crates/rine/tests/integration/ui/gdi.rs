use crate::common::{assert_run, fixture, run_rine};

#[test]
fn test_gdi_objects() {
    assert_run(
        "gdi_objects",
        0,
        "PASS: CreateCompatibleDC\n\
         PASS: CreateCompatibleBitmap\n\
         PASS: SelectObject(bitmap)\n\
         PASS: DeleteObject(selected bitmap) fails\n\
         PASS: SelectObject(restore old bitmap)\n\
         PASS: DeleteObject(bitmap)\n\
         PASS: CreateSolidBrush\n\
         PASS: CreatePen\n\
         PASS: DeleteDC\n\
         PASS: DeleteObject(brush)\n\
         PASS: DeleteObject(pen)\n\
         All GDI object tests passed",
    );
}

#[test]
fn test_gdi_rendering() {
    assert_run(
        "gdi_rendering",
        0,
        "PASS: CreateCompatibleDC\n\
         PASS: CreateCompatibleBitmap\n\
         PASS: SelectObject(bitmap)\n\
         PASS: BitBlt(WHITENESS)\n\
         PASS: TextOutA\n\
         PASS: TextOutW\n\
         PASS: BitBlt(SRCCOPY)\n\
         PASS: CreateWindowExA\n\
         PASS: GetDC\n\
         PASS: BitBlt(SRCCOPY onto window DC)\n\
         PASS: BitBlt(SRCCOPY onto child window DC)\n\
         BitBlt(BLACKNESS) return: 1\n\
         PASS: BitBlt(BLACKNESS)\n\
         PASS: BitBlt(unknown rop) fails\n\
         PASS: ReleaseDC\n\
         PASS: DeleteDC\n\
         All GDI rendering tests passed",
    );
}

#[test]
fn test_window_dc() {
    // The metric values themselves depend on the host's fonts, so the
    // fixture asserts them internally and just reports exit 0; this test
    // checks every contract line appeared.
    let output = run_rine(&fixture("window_dc"), &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code().unwrap_or(-1);

    assert_eq!(
        code, 0,
        "\n--- window_dc ---\nexpected exit code 0, got {code}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    for line in [
        "PASS: CreateWindowExA",
        "PASS: GetDC",
        "PASS: CreateFontW",
        "PASS: SelectObject(font) returns previous font",
        "PASS: GetTextExtentPoint32W measures the window DC",
        "PASS: metrics follow CreateFontW height",
        "PASS: DeleteDC(window DC) fails",
        "PASS: ReleaseDC",
        "PASS: ReleaseDC(second) fails",
        "PASS: GetTextExtentPoint32W(released DC) fails",
        "PASS: EndPaint closed the WM_PAINT session",
        "PASS: GetTextExtentPoint32A(paint DC) measures the drawn text",
        "PASS: TextOutA(paint DC) drew on the window surface",
        "All window DC tests passed",
    ] {
        assert!(
            stdout.lines().any(|l| l == line),
            "\n--- window_dc ---\nmissing line `{line}`\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}
