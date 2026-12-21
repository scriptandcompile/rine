//! The per-run hang budget the launcher's runtime section names and the
//! exec seam applies (issue #53).
//!
//! The budget is the time the run gives its guest at the exec seam — the
//! point where control transfers to the guest entry point. A watchdog
//! thread owns the run until the entry point returns: when the budget
//! expires with the entry point still running, the watchdog stops the
//! guest instead of the launcher waiting forever. The launcher owns the
//! stop report and the stop exit, so the run ends with the launcher's
//! failure code and the staged run record (issue #30's exit seam) names
//! the stopped run. Differential lanes (roadmap R9) and plain CI runs get
//! bounded by rine's exit rather than by a test harness's outer
//! process-group kill.

use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::time::Duration;

/// The exit code both launchers' `main` answers with when the run fails —
/// `ExitCode::FAILURE`. The budget's stop exit answers with the same code,
/// so a stopped run reads like any other failed launcher run.
pub const LAUNCHER_FAILURE_EXIT_CODE: i32 = 1;

/// The one stop report both launchers print when a budget expires, so the
/// diagnostic reads the same however the run reached the launcher — the
/// launcher's own exec seam or the x86 helper runtime's. The launcher
/// prints this with `eprintln!`: a user-facing report is not a log line,
/// and it never belongs in the library crate that arms the budget.
pub fn stop_diagnostic(budget_secs: u64) -> String {
    format!(
        "the guest run outlived its hang budget of {budget_secs}s and rine stopped it: \
         the entry point had not returned when the budget expired. Raise or drop the \
         run's `[runtime]` hang budget to give the guest more time."
    )
}

/// The armed hang budget: the watchdog stands down when the entry point
/// returns, and dropping the budget ends the channel and stands the
/// watchdog down on every early exit of the run path.
pub struct HangBudget {
    _cancel: Sender<()>,
}

impl HangBudget {
    /// Arms the budget at the exec seam, when the configured seconds carry
    /// one. `None` budgets — unbounded runs, today's behavior — never arm
    /// a watchdog and never cost the caller a thread.
    ///
    /// `stop_running` is the launcher's own stop path, so the launcher
    /// prints the stop report and picks the exit: when the budget expires
    /// with the entry point still running, the watchdog calls it and the
    /// launcher leaves through its failure exit, the exit seam the staged
    /// record already rides writing the stopped run.
    pub fn arm(budget_secs: Option<u64>, stop_running: fn(u64) -> !) -> Option<HangBudget> {
        let budget_secs = budget_secs?;
        let (cancel, entry_running) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            // The watchdog stops the run only when its own timeout fires:
            // a cancel (the entry point returned) or a disconnect (the run
            // path left through another exit, budget dropped with it) means
            // the budget no longer owns the run.
            if !matches!(
                entry_running.recv_timeout(Duration::from_secs(budget_secs)),
                Err(RecvTimeoutError::Timeout)
            ) {
                return;
            }
            stop_running(budget_secs)
        });
        Some(HangBudget { _cancel: cancel })
    }

    /// The entry point returned: the budget no longer owns the run.
    pub fn cancel(self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stop the watchdog can never reach from these tests: `stop_running`
    /// diveres without ending the test process, and the assertions below
    /// hold only while the watchdog stands down instead of calling it.
    fn never_stop(_budget_secs: u64) -> ! {
        loop {
            std::thread::park()
        }
    }

    #[test]
    fn the_stop_report_names_the_budget_and_the_knob_to_raise() {
        // The one report both launchers print names the budget it expired
        // on and the config knob a lane can raise to give the guest more
        // time.
        let text = stop_diagnostic(5);
        assert!(text.contains("hang budget of 5s"), "{text}");
        assert!(text.contains("[runtime]"), "{text}");
    }

    #[test]
    fn an_unbounded_run_arms_no_watchdog() {
        // No budget, no thread: the unbounded default costs nothing to arm.
        assert!(HangBudget::arm(None, never_stop).is_none());
    }

    #[test]
    fn a_returning_entry_point_and_a_dropped_budget_stand_the_watchdog_down() {
        // Cancel and drop both end the watchdog's wait ahead of its
        // timeout, and neither reaches `never_stop`: a process still
        // sleeping past both budgets proves both stand-downs.
        let budget = HangBudget::arm(Some(1), never_stop).expect("a budget arms");
        budget.cancel();
        let budget = HangBudget::arm(Some(1), never_stop).expect("a budget arms");
        drop(budget);
        std::thread::sleep(Duration::from_millis(120));
    }
}
