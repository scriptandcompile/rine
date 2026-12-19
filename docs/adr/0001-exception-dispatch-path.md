# 0001 — Exception dispatch path

Date: 2026-12-18
Status: accepted. Fixes the contract the roadmap R3 fault tickets code
against: #29 (faults become named records), #30 (TerminateProcess
exit-code path), #31 (INT1/ICEBP as records), #32 (configured disposition).
Spec: #25.

## Why this note exists

Roadmap R3 makes exception facts queryable data. Before the fault tickets
write code, one note fixes the chain order, the record shape, and the
exit-code path so the four tickets agree on the same contract. The code
today says none of this:

- A fault in a guest run lands in `top_level_fault_signal_handler`
  (`crates/platform/win-common/rine-common-kernel32/src/process.rs:1672`).
  It calls the guest's installed top-level filter, writes the staged
  record, and leaves through `libc::_exit` with `128 + signal`. No record
  names the fault's exception code or fault address anywhere, and nothing
  streams.
- ICEBP and INT3 traps never reach rine's handler: `SIGTRAP` is not in
  `FATAL_SIGNALS` (process.rs:41), and the trap default-kills the run.
- A call into an unimplemented export lands in `stub_function`
  (`crates/rine-dlls/src/registry.rs:513`), which prints to stderr and
  `abort()`s.
- kernel32 has no `TerminateProcess`. Only ntdll's `NtTerminateProcess`
  exists, and it handles self-process exit only.

## The chain, in order

The chain walks a fault through **fault stage → filter stage → exit-code
stage**, in that order. Each stage has one owner.

1. **Fault stage** — the fault handler in `rine-common-kernel32::process`,
   which becomes the **dispatcher**. It takes the host fatal signal, turns
   it into a Windows exception code and a fault address, and fills the
   fault record. It completes the record with a disposition after the
   filter stage settles, and streams it once on the dev socket before the
   exit-code stage: one record per fault, named even when the filter dies
   faulting, in which case the disposition reads
   `EXCEPTION_CONTINUE_SEARCH` (0).
2. **Filter stage** — the guest's own filter, installed with
   `SetUnhandledExceptionFilter` and stored through the existing global plus
   environment handoff. Nothing about the storage changes; the dispatcher
   calls it through `invoke_unhandled_exception_filter`. The filter body is
   guest code, and its disposition decides what happens next.
3. **Exit-code stage** — `TerminateProcess`, landing as a kernel32 export.
   It writes the staged record and ends the run. The dispatcher drives it
   after the filter stage unless the filter resumes the run.

## Signal intake: `sigaction`, `SA_SIGINFO`

The dispatcher installs its handlers with `sigaction` and `SA_SIGINFO` so
the record can read `si_addr` (the fault address) and `si_code` (which fault
it was). `FATAL_SIGNALS` gains `SIGTRAP`. The intake maps host signals to
Windows exception codes exactly as follows.

| Host signal (`si_code`) | Windows exception code | Value |
|---|---|---|
| `SIGSEGV` (`SEGV_MAPERR`, `SEGV_ACCERR`) | `EXCEPTION_ACCESS_VIOLATION` | `0xC0000005` |
| `SIGBUS` (`BUS_ADRERR` — an unmapped address) | `EXCEPTION_ACCESS_VIOLATION` | `0xC0000005` |
| `SIGBUS` (`BUS_ADRALN` — misaligned access) | `STATUS_DATATYPE_MISALIGNMENT` | `0x80000002` |
| `SIGILL` (`ILL_ILLOPC`, `ILL_ILLOPN`, `ILL_ILLADR`) | `STATUS_ILLEGAL_INSTRUCTION` | `0xC000001D` |
| `SIGILL` (`ILL_PRVOPC` — privileged opcode) | `STATUS_PRIVILEGED_INSTRUCTION` | `0xC0000096` |
| `SIGFPE` (`FPE_INTDIV`, `FPE_INTOVF`) | `STATUS_INTEGER_DIVIDE_BY_ZERO` / `STATUS_INTEGER_OVERFLOW` | `0xC0000094` / `0xC0000095` |
| `SIGFPE` (`FPE_FLTDIV`, `FPE_FLTOVF`, `FPE_FLTUND`, `FPE_FLTRES`, `FPE_FLTINV`, `FPE_FLTSUB`) | `STATUS_FLOAT_DIVIDE_BY_ZERO` / `_OVERFLOW` / `_UNDERFLOW` / `_INEXACT_RESULT` / `_INVALID_OPERATION` (twice, for `FPE_FLTINV` and `FPE_FLTSUB`) | `0xC000008E` / `0xC0000091` / `0xC0000093` / `0xC000008F` / `0xC0000090` |
| `SIGTRAP` (`TRAP_BRKPT` — the ICEBP lane, measured) | `EXCEPTION_BREAKPOINT` | `0x80000003` |
| `SIGTRAP` (`TRAP_TRACE` — single-step via trap flags or debug registers) | `STATUS_SINGLE_STEP` | `0x80000004` |
| `SIGTRAP` (`SI_KERNEL` — the kernel's INT3 lane, measured) | `EXCEPTION_BREAKPOINT`, fault address taken from the interrupted instruction pointer | `0x80000003` |
| `SIGABRT` | no record named — a host `abort()` has no Windows exception code | — |

The measured `si_code` answers are baked into the table above, and the
tickets own the regression fixtures that re-measure them: on an
x86_64 Linux host, ICEBP (`0xF1`) arrives as `TRAP_BRKPT`, INT3 arrives
`SI_KERNEL` with a nil `si_addr`, and INT1 (`int $1`) is not a trap at
all — it arrives `SIGSEGV` with `SI_KERNEL` and no address. The dispatcher
names the fault address from the interrupted instruction pointer whenever
`si_addr` is nil.

A `SIGABRT` stays in `FATAL_SIGNALS` and travels the crash path it travels
today — filter, staged record, exit `128 + SIGABRT` — but the dispatcher
names no fault record for it, because a host abort has no Windows
exception code.

## The fault record

The fault record is a data type in `rine-types`, shaped after Windows'
`EXCEPTION_RECORD` with naming fields added. Its keys are `snake_case`, and
a field the run cannot name is `null` — the rule the run record already
follows.

- `exception_code` — a `u32`, one of the codes above, or the synthesized
  code below.
- `fault_address` — a guest address, or `0` when no address belongs to the
  fault.
- `disposition` — the `EXCEPTION_*` value the filter returned:
  `EXCEPTION_CONTINUE_EXECUTION` (-1), `EXCEPTION_EXECUTE_HANDLER` (1), or
  `EXCEPTION_CONTINUE_SEARCH` (0); `0` when no filter was installed.
- naming fields — `dll`, `function`, and the registry's `maturity` tag,
  filled only when a stubbed export synthesized the fault.

The record streams as a new `DevEvent::FaultRecord` on the existing dev
socket, so rine-dev sees every fault the dispatcher touches. R8's
request/response queries are not part of R3: the dev socket only streams
the record, and answers no queries.

A synthesized fault from a stubbed export carries `RINE_UNIMPLEMENTED_EXPORT
= 0x406E0001` — a code with the customer-definable bit set, per the Windows
rule, so it cannot collide with a real NTSTATUS.

## INT1 and ICEBP

Measured on an x86_64 Linux host — the tickets own the fixtures that
re-measure these lanes on both arches:

- ICEBP (`0xF1`) arrives as `SIGTRAP` / `TRAP_BRKPT`, the kernel already
  advanced the instruction pointer past the probe, and `si_addr` points
  there. A handler that records and returns resumes the run right after
  the probe: the run survives to a clean exit.
- INT3 arrives as `SIGTRAP` / `SI_KERNEL` with a nil `si_addr`, and the
  pointer likewise already advanced. The dispatcher names the fault
  address from the interrupted instruction pointer and records
  `EXCEPTION_BREAKPOINT`; the run likewise survives.
- INT1 (`int $1`) is not a trap on this host: it arrives as `SIGSEGV` with
  `SI_KERNEL` and no address, and its `int` instruction re-faults forever
  on a plain resume. The dispatcher names the lane anyway: the record
  answers `STATUS_SINGLE_STEP` — INT1 is the historical debug single-step
  trap, #DB on Windows — with the fault address taken from the interrupted
  instruction pointer, and the dispatcher advances the pointer past the
  two-byte `int $1` so the run survives like the other trap lanes. This is
  what makes #31's INT1 fixture — named records, run survives to a clean
  exit — implementable.
- Single-step from armed trap flags or debug registers arrives
  `SIGTRAP` / `TRAP_TRACE` and records `STATUS_SINGLE_STEP`.

The survival contract: a `SIGTRAP` fault is recorded, not terminal. Once
the record is complete the handler returns and the run resumes — unless
the filter drove the exit-code stage. The kernel already advanced
the pointer past the probe, so resuming does not re-arm the trap. On
non-trap faults the exit-code stage follows; there, a plain resume
re-executes the faulting address.

## Exit-code stage and crash-lane parity

- The exit code for an unfiltered fault stays `128 + signal`. The Wine
  oracle exits this way already (a probe crash is exit `133` in the wire
  contract), and the R1 acceptance gate pins that lane. No ticket in R3
  changes it.
- `NtTerminateProcess` in ntdll stays as it is; the R3 tickets code the
  kernel32 export beside it, and a later track may deepen the ntdll half.
- `TerminateProcess` as a kernel32 export: called on the `self` process
  handle (or null), it writes the staged record, then leaves by
  `libc::_exit` with the given status — skipping the clean-run `atexit`
  handlers, as Windows does. That lets a guest filter end the run with the
  guest's own chosen code instead of host-signal arithmetic. Any other
  process handle answers the warning `NtTerminateProcess` answers today.
- The exception code never travels as the process exit code — POSIX exit
  status is 8 bits wide, and `0xC0000005` would arrive as `0x05`. It
  travels in the fault record and the run record instead.

## Where disposition config enters

The disposition for calls into stubbed or unimplemented exports lives in
the guest config file's runtime section (`AppConfig` in `rine-types::config`,
filled by the `rine-config` app): `terminate` (default, today's behavior),
`return-zero`, or `raise`. The DLL registry reads it where the fallback
stub is served today, replacing `stub_function`'s stderr line and
`abort()`. The stderr line never comes back: the wire contract keeps stderr
clean.

The dispositions enter the chain at different points:

- `return-zero` never enters it: the slot returns 0 and the run continues.
- `terminate` keeps today's behavior whole: `abort()` reaches the crash
  path it reaches now — filter, staged record, exit code — and only the
  stderr line leaves.
- `raise` enters at the chain's head as a synthesized fault record, naming
  the offending DLL and function from the registry's maturity tag.

Import resolution semantics do not change: an unimplemented ordinary import
still fails the resolution report before entry. The disposition governs
only calls that actually reach a slot — delay-load fallbacks and registry
fallback lookups.

## Consequences

- The R1 crash lane stays green: filter runs, run record names the fault,
  exit keeps `128 + signal`. Tickets #29–#31 must not regress it.
- Disposition config (`#32`) is separable from the fault chain; the chain
  only borrows its `raise` and exit-code paths.
- The glossary gains `exception dispatch path`, `dispatcher`,
  `fault record`, and `disposition`.

## Ruled out

- **Exception codes as exit codes.** POSIX exit status is 8 bits; the
  harness lane and the Wine diff (R9) both break. The records carry the
  code instead.
- **Walking guest SEH (`__try`/`__except`) frames.** Out of R3's scope per
  the spec; the chain promised is the one the wire contract exercises.
- **CLI flag for disposition.** The spec pins the config file so capture
  lanes can set it per run without changing argv.
