//! The record a fault gets when it reaches rine's dispatcher, and the
//! exception codes the record can name.
//!
//! A fault reaching rine's dispatch produces a named fault record: a
//! Windows exception code, a fault address, and a disposition, shaped after
//! Windows' `EXCEPTION_RECORD` with the naming fields the ADR adds. The
//! dispatcher (ADR-0001) fills the record at the fault stage, completes the
//! disposition after the filter stage settles, and streams it once on the
//! dev socket as a `FaultRecord` event before the exit-code stage ends the
//! run.
//!
//! Keys are `snake_case` and the schema reserves `null` for a field the run
//! cannot name rather than omitting it — the rule the run record already
//! follows. The naming fields (`dll`, `function`, `maturity`) arrive with
//! the fault a stubbed export synthesizes (issue #32); a fault that names
//! no export leaves them null.
//!
//! The exception code never travels as the process exit code: POSIX exit
//! status is 8 bits wide, and `0xC0000005` would arrive as `0x05`. It
//! travels in the fault record and the run record instead.

/// `EXCEPTION_ACCESS_VIOLATION` — `SIGSEGV`, and `SIGBUS` on an unmapped
/// address (ADR-0001's intake table).
pub const EXCEPTION_ACCESS_VIOLATION: u32 = 0xC000_0005;
/// `STATUS_DATATYPE_MISALIGNMENT` — `SIGBUS` on a misaligned access.
pub const STATUS_DATATYPE_MISALIGNMENT: u32 = 0x8000_0002;
/// `STATUS_BREAKPOINT` — `SIGTRAP`: the INT3 breakpoint trap and the 0xF1
/// ICEBP debug trap.
pub const STATUS_BREAKPOINT: u32 = 0x8000_0003;
/// `STATUS_SINGLE_STEP` — the debug faults no debug register attributes.
/// The `int 1` INT1 trap arrives as a `SIGSEGV` spelled `SI_KERNEL`; the
/// hardware single-step arrives as a `SIGTRAP` trap number 2.
pub const STATUS_SINGLE_STEP: u32 = 0x8000_0004;
/// `STATUS_ILLEGAL_INSTRUCTION` — `SIGILL` on an unknown opcode.
pub const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
/// `STATUS_PRIVILEGED_INSTRUCTION` — `SIGILL` on a privileged opcode.
pub const STATUS_PRIVILEGED_INSTRUCTION: u32 = 0xC000_0096;
/// `STATUS_INTEGER_DIVIDE_BY_ZERO` — `SIGFPE` on `FPE_INTDIV`.
pub const STATUS_INTEGER_DIVIDE_BY_ZERO: u32 = 0xC000_0094;
/// `STATUS_INTEGER_OVERFLOW` — `SIGFPE` on `FPE_INTOVF`.
pub const STATUS_INTEGER_OVERFLOW: u32 = 0xC000_0095;
/// `STATUS_FLOAT_DIVIDE_BY_ZERO` — `SIGFPE` on `FPE_FLTDIV`.
pub const STATUS_FLOAT_DIVIDE_BY_ZERO: u32 = 0xC000_008E;
/// `STATUS_FLOAT_OVERFLOW` — `SIGFPE` on `FPE_FLTOVF`.
pub const STATUS_FLOAT_OVERFLOW: u32 = 0xC000_0091;
/// `STATUS_FLOAT_UNDERFLOW` — `SIGFPE` on `FPE_FLTUND`.
pub const STATUS_FLOAT_UNDERFLOW: u32 = 0xC000_0093;
/// `STATUS_FLOAT_INEXACT_RESULT` — `SIGFPE` on `FPE_FLTRES`.
pub const STATUS_FLOAT_INEXACT_RESULT: u32 = 0xC000_008F;
/// `STATUS_FLOAT_INVALID_OPERATION` — `SIGFPE` on `FPE_FLTINV` or
/// `FPE_FLTSUB`.
pub const STATUS_FLOAT_INVALID_OPERATION: u32 = 0xC000_0090;

/// The synthesized code a fault from a stubbed export carries (ADR-0001).
/// The customer-definable bit keeps it clear of the real NTSTATUS range.
pub const RINE_UNIMPLEMENTED_EXPORT: u32 = 0x406E_0001;

/// The disposition values a guest's top-level filter returns, named the way
/// Windows names them. The dispatcher stores the filter's own value in the
/// record, or `EXCEPTION_CONTINUE_SEARCH` when no filter was installed.
pub const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
/// The disposition the record carries when no filter was installed.
pub const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// The disposition asking for the exit-code stage.
pub const EXCEPTION_EXECUTE_HANDLER: i32 = 1;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// The named description of one fault (issue #29): what Windows calls the
/// exception code, where the fault happened, and how the filter stage
/// settled. The dispatcher streams it on the dev socket; the run record
/// keeps naming the run only through its outcome's exit code, as stage R1
/// staged it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct FaultRecord {
    /// One of the `EXCEPTION_*`/`STATUS_*` codes above, named at the fault
    /// stage from the host signal and its `si_code`.
    pub exception_code: u32,
    /// The guest address the fault reached, or 0 when no address belongs to
    /// the fault.
    pub fault_address: u64,
    /// The `EXCEPTION_*` value the filter stage settled on: the filter's own
    /// return value, or `EXCEPTION_CONTINUE_SEARCH` with no filter
    /// installed.
    pub disposition: i32,
    /// The DLL a stubbed export faulted in, when the fault came from a
    /// synthesized slot (issue #32). The dispatcher's signal faults name no
    /// export, so they leave this null.
    pub dll: Option<String>,
    /// The export a stubbed slot served, when the fault came from a
    /// synthesized slot (issue #32).
    pub function: Option<String>,
    /// The registry's maturity tag naming the slot the fault came from,
    /// for the fallback stub `unimplemented` (issue #32).
    pub maturity: Option<String>,
}

// The schema tests read the record's wire format through serde_json, which
// the `run_record` feature is the only gate that pulls in. With the feature
// off the record still exists, it just carries no wire format for the tests
// to read.
#[cfg(all(test, feature = "run_record"))]
mod tests {
    use super::*;

    fn fault_record() -> FaultRecord {
        FaultRecord {
            exception_code: EXCEPTION_ACCESS_VIOLATION,
            fault_address: 0xdead,
            disposition: EXCEPTION_CONTINUE_SEARCH,
            dll: None,
            function: None,
            maturity: None,
        }
    }

    #[test]
    fn a_fault_record_leads_with_its_three_named_fields() {
        // The ADR fixes the shape: the record arrives as the event's own
        // section, keys snake_case, and a consumer reads the exception code
        // first.
        let document: serde_json::Value =
            serde_json::to_value(fault_record()).expect("the record must serialize");
        assert_eq!(
            document,
            serde_json::json!({
                "exception_code": 0xC000_0005u32,
                "fault_address": 0xdeadu64,
                "disposition": 0,
                "dll": null,
                "function": null,
                "maturity": null,
            })
        );
    }

    #[test]
    fn naming_fields_round_trip_once_the_fault_fills_them() {
        // The naming fields belong to issue #32's synthesized fault; the
        // schema carries them null-valued for every other fault.
        let record = FaultRecord {
            exception_code: RINE_UNIMPLEMENTED_EXPORT,
            fault_address: 0,
            disposition: EXCEPTION_CONTINUE_SEARCH,
            dll: Some("dll_broken.dll".to_owned()),
            function: Some("broken_helper".to_owned()),
            maturity: Some("stubbed".to_owned()),
        };
        let json = serde_json::to_string(&record).expect("the record must serialize");
        let document: serde_json::Value =
            serde_json::from_str(&json).expect("the record must parse");
        assert_eq!(document["dll"], "dll_broken.dll");
        assert_eq!(document["function"], "broken_helper");
        assert_eq!(document["maturity"], "stubbed");
    }

    #[test]
    fn a_record_reads_its_exception_code_back_through_the_wire() {
        let record = FaultRecord {
            exception_code: STATUS_ILLEGAL_INSTRUCTION,
            fault_address: 0,
            disposition: EXCEPTION_EXECUTE_HANDLER,
            ..fault_record()
        };
        let json = serde_json::to_string(&record).expect("the record must serialize");
        let round_trip: FaultRecord =
            serde_json::from_str(&json).expect("the record must come back");
        assert_eq!(round_trip.exception_code, 0xC000_001D);
        assert_eq!(round_trip.disposition, EXCEPTION_EXECUTE_HANDLER);
    }
}
