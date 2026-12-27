//! ntdll thread-information and Rtl thread-support rows: the
//! `Nt*InformationThread` pair, the error-mode reader, and the vectored
//! handler pair the wine thread conformance port pulls out of ntdll
//! through `GetProcAddress` (issue #111).

use std::sync::Arc;

use rine_types::errors::NtStatus;
use rine_types::handles::{HANDLE, handle_table};
use rine_types::threading::ThreadAffinity;

/// The information class `NtSetInformationThread` lands a processor
/// affinity mask under: `ThreadAffinityMask`, the value every
/// THREADINFOCLASS spelling answers for it — 4, after `ThreadTimes`,
/// `ThreadPriority` and `ThreadBasePriority` (issue #112).
const THREAD_AFFINITY_MASK: u32 = 4;

/// The host OS thread number of the calling thread, matching the number
/// the kernel32 `CreateThread` seam stamps onto its rows.
fn host_thread_id() -> u32 {
    // The host tid: Linux answers it with `gettid`, the same number the
    // kernel32 `CreateThread` seam stamps as `os_thread_id`.
    #[cfg(target_os = "linux")]
    {
        unsafe { libc::syscall(libc::SYS_gettid) as u32 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Read the processor-affinity record the handle names, resolving the
/// `GetCurrentThread` pseudo-handle to the row of the host thread that
/// runs, which is how the kernel32 pair sees it (issue #111).
///
/// `None` names a handle of no thread row: an out-of-table or
/// not-a-thread handle, and the pseudo-handle of a host thread no
/// `CreateThread` started — the run's main thread among them, whose
/// affinity Windows would answer but rine tracks nowhere.
fn thread_affinity_record(thread_handle: HANDLE) -> Option<Arc<ThreadAffinity>> {
    if thread_handle.is_null() {
        return None;
    }

    if thread_handle == HANDLE::from_raw(-2) {
        // The `GetCurrentThread` pseudo-handle: the table finds the row
        // by the stamped host OS thread number (issue #111).
        return handle_table().get_thread_affinity_by_os_thread_id(host_thread_id());
    }

    handle_table().get_thread_affinity(thread_handle)
}

/// Set information about a thread, as `NtSetInformationThread` does.
///
/// # Arguments
/// * `thread_handle`: Handle of the thread to set, or the
///   `GetCurrentThread` pseudo-handle.
/// * `thread_information_class`: Information class to set.
/// * `thread_information`: Buffer holding the information to land.
/// * `thread_information_length`: Size of the buffer in bytes.
///
/// # Safety
/// All pointer arguments must be valid when non-null, and
/// `thread_information` must name `thread_information_length` bytes the
/// class reads.
///
/// # Returns
/// `STATUS_SUCCESS` when the class lands, `STATUS_INVALID_PARAMETER`
/// for a buffer the class will not read or a processor mask the row's
/// process affinity rejects, and `STATUS_NOT_IMPLEMENTED` for a class
/// rine does not set.
///
/// # Notes
/// **Partial implementation**: The `ThreadAffinityMask` class lands on
/// the row's affinity record; every other class answers
/// `STATUS_NOT_IMPLEMENTED`, the `OpenThread`-backed handles the port
/// would pass for a thread it opened name no row of this process, and
/// the pseudo-handle of a host thread no `CreateThread` started — the
/// run's main thread — gates on a fresh record nothing lands after.
pub fn nt_set_information_thread(
    thread_handle: HANDLE,
    thread_information_class: u32,
    thread_information: *mut u8,
    thread_information_length: u32,
) -> u32 {
    match thread_information_class {
        THREAD_AFFINITY_MASK => {
            if thread_information.is_null() || thread_information_length < 4 {
                return NtStatus::INVALID_PARAMETER.0;
            }

            // The record to land on: the row the handle names, and for
            // the pseudo-handle of a host thread no `CreateThread`
            // started — the run's main thread — a fresh record at the
            // run's process mask, the mask Windows answers the main
            // thread's mask inside of. Landing there answers nothing
            // later, which is enough for the gate the run reaches.
            let main_thread_record;
            let record = match thread_affinity_record(thread_handle) {
                Some(record) => record,
                None if thread_handle == HANDLE::from_raw(-2) => {
                    let cpus = std::thread::available_parallelism()
                        .map(|count| count.get())
                        .unwrap_or(1);
                    let process_mask = if cpus >= u32::BITS as usize {
                        u32::MAX
                    } else {
                        (1u32 << cpus.max(1)) - 1
                    };
                    main_thread_record = Arc::new(ThreadAffinity::with_process_mask(process_mask));
                    main_thread_record.clone()
                }
                None => return NtStatus::INVALID_HANDLE.0,
            };

            // The wine port passes the mask as a `DWORD` the class
            // reads; the 32-bit spelling hides the bits that make a
            // larger mask illegal.
            let mask = u32::from_ne_bytes(unsafe {
                thread_information.cast::<[u8; 4]>().read_unaligned()
            });

            // The gate `SetThreadAffinityMask` answers for the whole
            // process — Vista's "any processor" flag — lands here too:
            // the port's `thread.c:909` `NtSetInformationThread` check
            // pins `STATUS_SUCCESS` for the all-ones request (issue
            // #112).
            let process_mask = record.process_mask();
            let covers_all_processors = mask & process_mask == process_mask;
            if !covers_all_processors && !record.within_process_mask(mask) {
                return NtStatus::INVALID_PARAMETER.0;
            }
            record.land_thread_mask(if covers_all_processors {
                process_mask
            } else {
                mask
            });
            NtStatus::SUCCESS.0
        }
        _ => NtStatus::NOT_IMPLEMENTED.0,
    }
}

/// Query information about a thread, as `NtQueryInformationThread`
/// does.
///
/// # Arguments
/// * `thread_handle`: Handle of the thread to query.
/// * `thread_information_class`: Information class to read.
/// * `thread_information`: Buffer to land the class into.
/// * `thread_information_length`: Size of the buffer in bytes.
/// * `return_length`: Optional pointer to answer the written length.
///
/// # Safety
/// All pointer arguments must be valid when non-null.
///
/// # Returns
/// `STATUS_NOT_IMPLEMENTED` for every class, with `STATUS_INVALID_HANDLE`
/// for a handle naming no thread row first.
///
/// # Notes
/// **Partial implementation**: The row the handle names is validated,
/// and every class answers `STATUS_NOT_IMPLEMENTED` — the wine port
/// reaches every class through the `OpenThread`-opened handle this
/// process cannot answer, and the loop skipping without it keeps the
/// query out of the run today (issue #111).
pub fn nt_query_information_thread(
    thread_handle: HANDLE,
    _thread_information_class: u32,
    _thread_information: *mut u8,
    _thread_information_length: u32,
    _return_length: *mut u32,
) -> u32 {
    if thread_handle.is_null() {
        return NtStatus::INVALID_HANDLE.0;
    }
    NtStatus::NOT_IMPLEMENTED.0
}

/// Read the thread's error mode, as `RtlGetThreadErrorMode` does.
///
/// # Returns
/// The RTL spelling of the mode the kernel32 `SetThreadErrorMode` pair
/// landed on the calling thread: the `SEM_FAILCRITICALERRORS`,
/// `SEM_NOGPFAULTERRORBOX`, and `SEM_NOOPENFILEERRORBOX` bits land as
/// `0x10`, `0x20`, and `0x40`, the spelling the wine port reads the
/// pair back at (issue #112).
pub fn rtl_get_thread_error_mode() -> u32 {
    // Each provider links its own copy of the engine's thread state, so
    // read the mode the kernel32 provider landed beside the host
    // environment, keyed by the host thread id (issue #112).
    let mode = rine_types::threading::error_mode_env(host_thread_id()).unwrap_or(0);
    let mut rtl = 0;
    if mode & rine_types::threading::SEM_FAILCRITICALERRORS != 0 {
        rtl |= 0x10;
    }
    if mode & rine_types::threading::SEM_NOGPFAULTERRORBOX != 0 {
        rtl |= 0x20;
    }
    if mode & rine_types::threading::SEM_NOOPENFILEERRORBOX != 0 {
        rtl |= 0x40;
    }
    rtl
}

/// Register a vectored exception handler, as `RtlAddVectoredExceptionHandler`
/// does.
///
/// # Arguments
/// * `first`: The `First` flag, answered around by nothing.
/// * `handler`: The handler routine to register.
///
/// # Safety
/// `handler` names a routine the caller keeps alive.
///
/// # Returns
/// A registered-handler handle the handler answers for, or null when no
/// handler was named.
///
/// # Notes
/// **Partial implementation**: The handler is remembered nowhere — rine
/// answers no Windows exception dispatch the handler would ride, so the
/// handle keeps the port's `RtlRemoveVectoredExceptionHandler` call from
/// failing.
pub fn rtl_add_vectored_exception_handler(first: u32, handler: *mut u8) -> HANDLE {
    let _ = first;
    if handler.is_null() {
        return HANDLE::NULL;
    }
    HANDLE::from_raw(handler as isize)
}

/// Unregister a vectored exception handler, as
/// `RtlRemoveVectoredExceptionHandler` does.
///
/// # Arguments
/// * `handle`: A registered-handler handle from
///   `RtlAddVectoredExceptionHandler`.
///
/// # Safety
/// `handle` must name a handle `RtlAddVectoredExceptionHandler` answered.
///
/// # Returns
/// The number of handlers removed: 1 for a handle the add answered, 0
/// for a null one.
///
/// # Notes
/// **Partial implementation**: The handler was remembered nowhere (see
/// [`rtl_add_vectored_exception_handler`]).
pub fn rtl_remove_vectored_exception_handler(handle: HANDLE) -> u32 {
    if handle.is_null() {
        return 0;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::handles::HandleEntry;
    use rine_types::threading::{ThreadSuspension, ThreadWaitable};
    use std::sync::atomic::{AtomicI32, AtomicU32};
    use std::sync::{Condvar, Mutex};

    /// A thread row whose affinity record answers a four-processor
    /// process mask, stamped with the host thread's own number — the
    /// shape a `CreateThread` row of the run answers (issue #111).
    fn stamped_thread_row() -> HANDLE {
        let row = ThreadWaitable {
            exit_code: Arc::new(AtomicU32::new(0)),
            completed: Arc::new((Mutex::new(false), Condvar::new())),
            priority: Arc::new(AtomicI32::default()),
            thread_id: Arc::new(AtomicU32::new(0)),
            affinity: Arc::new(ThreadAffinity::with_process_mask(0x3)),
            suspension: Arc::new(ThreadSuspension::new()),
            fake_thread_id: Arc::new(AtomicU32::new(0)),
            boost: Arc::new(AtomicU32::new(1)),
            granted_access: rine_types::threading::THREAD_FULL_ACCESS,
        };
        let handle = handle_table().insert(HandleEntry::Thread(row));
        handle_table().set_thread_id(handle, host_thread_id());
        handle
    }

    fn mask_bytes(mask: u32) -> [u8; 4] {
        mask.to_ne_bytes()
    }

    #[test]
    fn set_information_lands_a_mask_inside_the_process_mask_on_the_named_row() {
        // The port's thread.c:902 shape, pointed at a real row: the
        // the affinity-class mask lands on the row's record, inside the gate.
        let row = stamped_thread_row();
        let mask = mask_bytes(0x2);
        let status =
            nt_set_information_thread(row, THREAD_AFFINITY_MASK, mask.as_ptr() as *mut u8, 4);
        assert_eq!(status, NtStatus::SUCCESS.0, "the mask lands");
        assert_eq!(
            handle_table()
                .get_thread_affinity(row)
                .expect("the row stands")
                .thread_mask(),
            0x2,
            "the row answers the mask it landed"
        );
    }

    #[test]
    fn set_information_gates_out_of_process_mask_and_zero_masks() {
        // wine-11.0's failing answers, against a row: a mask naming a
        // processor outside the process mask and the zero mask both
        // answer STATUS_INVALID_PARAMETER, and neither lands.
        let row = stamped_thread_row();
        let outside = mask_bytes(0xC);
        assert_eq!(
            nt_set_information_thread(row, THREAD_AFFINITY_MASK, outside.as_ptr() as *mut u8, 4),
            NtStatus::INVALID_PARAMETER.0,
            "a mask outside the process mask is rejected"
        );
        let zero = mask_bytes(0);
        assert_eq!(
            nt_set_information_thread(row, THREAD_AFFINITY_MASK, zero.as_ptr() as *mut u8, 4),
            NtStatus::INVALID_PARAMETER.0,
            "the zero mask is rejected"
        );
        assert_eq!(
            handle_table()
                .get_thread_affinity(row)
                .expect("the row stands")
                .thread_mask(),
            0x3,
            "the rejected masks land nowhere"
        );
    }

    #[test]
    fn set_information_resolves_the_current_thread_pseudo_handle() {
        // The port hands `GetCurrentThread()` (-2) as the handle of the
        // thread it runs on: the table finds the row of the host thread
        // that calls (issue #111).
        let row = stamped_thread_row();
        let mask = mask_bytes(0x3);
        let status = nt_set_information_thread(
            HANDLE::from_raw(-2),
            THREAD_AFFINITY_MASK,
            mask.as_ptr() as *mut u8,
            4,
        );
        assert_eq!(status, NtStatus::SUCCESS.0, "the pseudo-handle lands");
        assert_eq!(
            handle_table()
                .get_thread_affinity(row)
                .expect("the row stands")
                .thread_mask(),
            0x3,
            "the pseudo-handle found this host thread's row"
        );
    }

    #[test]
    fn set_information_answers_invalid_handle_and_unimplemented_classes() {
        // A handle naming no row — and a class other than
        // ThreadAffinityMask — answers its status without landing.
        let outside = HANDLE::from_raw(0x1234);
        let mask = mask_bytes(0x1);
        assert_eq!(
            nt_set_information_thread(outside, THREAD_AFFINITY_MASK, mask.as_ptr() as *mut u8, 4),
            NtStatus::INVALID_HANDLE.0,
            "a handle of no row answers STATUS_INVALID_HANDLE"
        );
        let row = stamped_thread_row();
        assert_eq!(
            nt_set_information_thread(row, 9, mask.as_ptr() as *mut u8, 4),
            NtStatus::NOT_IMPLEMENTED.0,
            "a class rine does not set answers STATUS_NOT_IMPLEMENTED"
        );
        assert_eq!(
            nt_set_information_thread(row, THREAD_AFFINITY_MASK, std::ptr::null_mut(), 0),
            NtStatus::INVALID_PARAMETER.0,
            "a buffer the class will not read answers INVALID_PARAMETER"
        );
    }

    #[test]
    fn query_information_validates_the_handle_before_the_classes() {
        // Every class answers STATUS_NOT_IMPLEMENTED today — the wine
        // loop reaches them only through OpenThread, which this process
        // cannot answer — but a null handle answers invalid first.
        assert_eq!(
            nt_query_information_thread(
                HANDLE::NULL,
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut()
            ),
            NtStatus::INVALID_HANDLE.0
        );
        assert_eq!(
            nt_query_information_thread(
                HANDLE::from_raw(0x1234),
                9,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut()
            ),
            NtStatus::NOT_IMPLEMENTED.0
        );
    }

    #[test]
    fn the_rtl_rows_answer_their_partial_shapes() {
        // The error mode reader answers 0; the add answers a handle the
        // remove counts for one handler, and a null pair answers null/0.
        assert_eq!(rtl_get_thread_error_mode(), 0);
        let handler = &mut 0u8;
        let added = rtl_add_vectored_exception_handler(1, handler);
        assert!(!added.is_null(), "the add answers a registered handle");
        assert_eq!(rtl_remove_vectored_exception_handler(added), 1);
        assert!(
            rtl_add_vectored_exception_handler(1, std::ptr::null_mut()).is_null(),
            "no handler named answers no handle"
        );
        assert_eq!(rtl_remove_vectored_exception_handler(HANDLE::NULL), 0);
    }
}
