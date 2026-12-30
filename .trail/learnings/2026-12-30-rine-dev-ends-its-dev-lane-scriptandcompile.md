---
title: rine-dev ends its dev lane on EOF and execs its relaunch in place
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-e3f995df
scope: repo
status: active
replaces: l-2c790b9a
src: agent
touches:
  - crates/rine-dev/src/main.rs
---

## Decided
- crates/rine-dev/src/main.rs: the dev socket's EOF is never an error worth the terminal. The Dec 26 gate (print unless a ProcessExited frame had been consumed) still shouted "recv error: connection closed" for every run that ends without naming its exit: a fault in the guest (fault_access_violation, the WIP .trail/NOTEPAD.exe) or an import the launcher refused (unimplemented_import). EOF now ends the lane in silence; only a non-EOF channel error prints, since that is a broken channel beside a live run.
- The run's exit code rides the dashboard's child.wait() over its rine child (run_exit_code + name_run_exit): the snapshot row and a synthetic dev-event ProcessExited go out, so the dashboard reads "exited - code 139" for a crashed run instead of the unknown code the old -1 spelled.
- relaunch_rine_dev_with_exe now execs in place (libc::execv) instead of spawn + AppHandle::exit. On the File-menu / Recent / drag-drop load paths the old process exits while the spawned copy keeps the terminal's stdio and process group, so the terminal holds a rine-dev no window owns once the visible window closes — the user pays for it with Ctrl-C. execv keeps the pid, stdio and process group, so the window closing ends the job the shell waits on.
## Tried and ruled out
- Silencing on a consumed ProcessExited frame (the Dec 26 fix): misses crashed runs and failed-import runs, which stream FaultRecord / ImportsResolved and then die.
- Consulting the run's recorded process exit at EOF: racy, the socket EOFs before child.wait() returns, so nothing is recorded yet; the print decision hangs off the error kind alone.
## Watch out
- rine-dev builds on unix only (std::os::unix::process::CommandExt is imported unconditionally), so the exec path needs no cfg(windows).
- The Dec 26 learning still stands for the x86 EPIPE race (silent send failure) and for killpg of the process_group(0) tree; only its ProcessExited-frame gate is superseded.
