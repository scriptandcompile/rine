//! The document entries a print job rides on: `StartDoc`, `StartPage`,
//! `EndPage`, `EndDoc`, and `AbortDoc`.
//!
//! The run mounts no print spool, so every entry answers the Win32 failure
//! value: a document is never started, and the pages and document entries
//! that follow have no job to work on.

/// Starts a print job on a device context (`StartDoc`).
///
/// # Arguments
/// * `hdc` - A handle to the device context the job would start on.
/// * `doc_info` - A pointer to a `DOCINFO` structure naming the document.
///
/// # Returns
/// `SP_ERROR` (0). A document entry's failure value.
///
/// # Notes
/// Missing implementation features:
/// - No print spool exists, so every start answers 0. Once the run mounts
///   a print backend, `StartDoc` returns a job number greater than zero and
///   spooling begins on the device context.
pub fn start_doc(hdc: usize, doc_info: usize) -> i32 {
    let _ = (hdc, doc_info);
    0
}

/// Ends the current page of the print job and starts the next page
/// (`StartPage` ends a page for the next one, as Win32 documents).
///
/// # Arguments
/// * `hdc` - A handle to the device context holding the job.
///
/// # Returns
/// `SP_ERROR` (0), the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` never opened a job, so the page entry has no job to advance
///   and answers 0.
pub fn start_page(hdc: usize) -> i32 {
    let _ = hdc;
    0
}

/// Ends a page of the print job (`EndPage`).
///
/// # Arguments
/// * `hdc` - A handle to the device context holding the job.
///
/// # Returns
/// `SP_ERROR` (0), the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` never opened a job, so the page entry has no page to end
///   and answers 0.
pub fn end_page(hdc: usize) -> i32 {
    let _ = hdc;
    0
}

/// Ends the print job on a device context (`EndDoc`).
///
/// # Arguments
/// * `hdc` - A handle to the device context holding the job.
///
/// # Returns
/// `SP_ERROR` (0), the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` never opened a job, so the document entry has nothing to
///   close and answers 0.
pub fn end_doc(hdc: usize) -> i32 {
    let _ = hdc;
    0
}

/// Aborts the current print job and discards anything it spooled (`AbortDoc`).
///
/// # Arguments
/// * `hdc` - A handle to the device context holding the job.
///
/// # Returns
/// `SP_ERROR` (0), the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` never opened a job, so the abort entry has no job to cancel
///   and answers 0.
pub fn abort_doc(hdc: usize) -> i32 {
    let _ = hdc;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_document_entries_answer_the_print_job_failure_value() {
        // The run holds no print spool, so every entry fails the way a
        // Win32 document entry fails when no job is open.
        assert_eq!(start_doc(0, 0), 0);
        assert_eq!(start_page(0), 0);
        assert_eq!(end_page(0), 0);
        assert_eq!(end_doc(0), 0);
        assert_eq!(abort_doc(0), 0);
    }
}
