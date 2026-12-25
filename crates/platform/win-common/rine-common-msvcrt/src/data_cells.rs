struct SyncPtr<T>(T);

unsafe impl<T> Sync for SyncPtr<T> {}
unsafe impl<T> Send for SyncPtr<T> {}

fn leaked_i32(initial: i32) -> *mut i32 {
    Box::into_raw(Box::new(initial))
}

fn leaked_usize(initial: usize) -> *mut usize {
    Box::into_raw(Box::new(initial))
}

// Owner: the CRT data cells the msvcrt exports hand out (`_commode`,
// `_fmode`, `_environ`, `_wenviron`, `_wcmdln`): leaked cells, no handle
// space. The run's session state bundle owns the cells (issue #92,
// roadmap R10e); a second attempt in one process hands out its own
// cells (docs/singleton-inventory.md).
struct DataCells {
    commode: SyncPtr<*mut i32>,
    fmode: SyncPtr<*mut i32>,
    initenv: SyncPtr<*mut usize>,
    winitenv: SyncPtr<*mut usize>,
    // The `__mb_cur_max` cell the old 32-bit msvcrt exports as data, not a
    // function: the maximum multibyte length the run's locale answers.
    mb_cur_max: SyncPtr<*mut i32>,
    // The wide command-line block stays a leaked block on purpose: the
    // `_wcmdln` export hands its pointer to emulated CRT code, which may
    // hand it back to `free`, so the cell must never hand out an
    // allocation it owns and later drops itself — that would be the
    // double-free.
    wcmdln: SyncPtr<*mut u16>,
    wcmdln_ptr: SyncPtr<*mut usize>,
}

impl DataCells {
    fn new() -> Self {
        let wcmdln: *mut u16 = Box::into_raw(build_wcmdln()).cast();
        let wcmdln_ptr = SyncPtr(leaked_usize(wcmdln as usize));
        Self {
            commode: SyncPtr(leaked_i32(0)),
            fmode: SyncPtr(leaked_i32(0)),
            initenv: SyncPtr(leaked_usize(0)),
            winitenv: SyncPtr(leaked_usize(0)),
            wcmdln: SyncPtr(wcmdln),
            wcmdln_ptr,
            mb_cur_max: SyncPtr(leaked_i32(1)),
        }
    }
}

fn data_cells() -> &'static DataCells {
    rine_types::session_state::state_cell(DataCells::new)
}

/// The `_wcmdln` string itself: the joined command line, built once per
/// run from the guest's own argv, space-containing arguments quoted.
fn build_wcmdln() -> Box<[u16]> {
    let args: Vec<String> = rine_types::guest_argv::guest_argv();
    let joined = args
        .iter()
        .map(|a| {
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    joined
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>()
        .into_boxed_slice()
}

/// Gets a pointer to the commit mode variable.
///
/// # Returns
/// A pointer to the commit mode variable, which controls how the CRT handles file buffering and flushing.
///
/// # Notes
/// This is called by CRT implementations to get a pointer to the commit mode variable.
/// We return a pointer to a variable in our data cell module..
/// In a production implementation, this would be a properly implemented variable that controls CRT behavior.
/// Currently, this is just a stub that returns a pointer to a variable that is not actually used.
pub fn commode_ptr() -> *mut i32 {
    data_cells().commode.0
}

/// Gets a pointer to the run's `__mb_cur_max` data cell, the maximum
/// multibyte-character length for the run's locale.
pub fn mb_cur_max_ptr() -> *mut i32 {
    data_cells().mb_cur_max.0
}

/// Gets a pointer to the file mode variable.
///
/// # Returns
/// A pointer to the file mode variable, which controls how the CRT handles file buffering and flushing.
///
/// # Notes
/// This is called by CRT implementations to get a pointer to the file mode variable.
/// We return a pointer to a variable in our data cell module.
/// In a production implementation, this would be a properly implemented variable that controls CRT behavior.
/// Currently, this is just a stub that returns a pointer to a variable that is not actually used.
pub fn fmode_ptr() -> *mut i32 {
    data_cells().fmode.0
}

/// Get a pointer to the environment variable array.
///
/// # Safety
/// This is unsafe because the CRT expects this to return a valid pointer to an array of
/// C strings representing the environment variables.
/// Incorrect handling could lead to undefined behavior in CRT functions that access environment variables.
///
/// # Returns
/// Returns a pointer to the environment variable array, which is an array of C strings (char*).
///
/// # Notes
/// Called by the CRT to get the environment variables. We return a pointer to an empty environment
/// since we provide the real environment via `__getmainargs`.
/// This should return a pointer to the actual environment variables.
pub fn initenv_ptr() -> *mut usize {
    data_cells().initenv.0
}

pub fn winitenv_ptr() -> *mut usize {
    data_cells().winitenv.0
}

/// Get a pointer to the wide-character command-line string.
///
/// # Returns
/// A pointer to a null-terminated UTF-16LE command line string,
/// reconstructed from the guest's own argv with space-containing arguments
/// quoted. The returned pointer is valid for the lifetime of the run.
///
/// # Notes
/// This provides the backing data for the `_wcmdln` export in msvcrt.dll.
/// The command line is built once per run and cached.
/// The reconstruction from argv may differ from the original command line
/// provided by the OS (e.g., quoting, whitespace normalization).
/// Wildcard expansion is not performed.
pub fn wcmdln_str() -> *const u16 {
    data_cells().wcmdln.0 as *const u16
}

/// Get the address of the `_wcmdln` data cell.
///
/// `_wcmdln` in msvcrt is a data export with type `wchar_t*`, so importers
/// expect the IAT slot to point at storage that contains a wide-string pointer.
pub fn wcmdln_ptr() -> *mut usize {
    data_cells().wcmdln_ptr.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcmdln_str_returns_non_null() {
        let ptr = wcmdln_str();
        assert!(!ptr.is_null());
    }

    #[test]
    fn wcmdln_str_is_null_terminated() {
        let ptr = wcmdln_str();
        assert!(!ptr.is_null());
        unsafe {
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            assert!(len > 0, "command line should not be empty");
        }
    }
}
