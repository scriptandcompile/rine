#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::{CString, c_char};
use std::io::{BufRead, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use rine_channel::{
    DevEvent, DevFrame, DevReceiver, OutputStream, QueryAnswer, StateAnswer, StateQuery,
};
use rine_dev_lib::*;
use tauri::menu::{MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, State, WindowEvent};

struct AppState(Mutex<StateSnapshot>);

/// The process group the dashboard spawned its runtime child into, once a
/// run lives. The runtime tree — `rine`, and on x86 the `rine32` helper
/// beside it — shares one group, so closing the dashboard can signal the
/// whole tree: a run's window outlived the dashboard before, the guest
/// left sitting in its message loop with its dashboard gone.
struct RuntimeChildGroup(Mutex<Option<i32>>);

/// Signal the run's whole process group, when one was ever spawned. A run
/// that already ended answers with nothing: the signal is ignored.
fn kill_runtime_child(handle: &tauri::AppHandle) {
    let Some(group) = handle.try_state::<RuntimeChildGroup>() else {
        return;
    };
    let pgid = *group.0.lock().unwrap();
    if let Some(pgid) = pgid {
        // SAFETY: the group id names the process group this dashboard
        // spawned. Its run's own exit reaps it; an already-dead group
        // answers ESRCH, which this ignores.
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
    }
}

/// How many recorded calls a snapshot keeps. A long run grows the call lane
/// without bound, so the list is capped to the most recent rows the way the
/// roadmap's bounded probes bound memory (issue #47).
const MAX_RECORDED_CALLS: usize = 1_000;

#[tauri::command]
fn get_state(state: State<'_, AppState>) -> StateSnapshot {
    state.0.lock().unwrap().clone()
}

#[tauri::command]
fn save_memory_dump(suggested_name: String, content: String) -> Result<Option<String>, String> {
    let path = rfd::FileDialog::new()
        .set_title("Save Memory Dump")
        .set_file_name(&suggested_name)
        .save_file();

    let Some(path) = path else {
        return Ok(None);
    };

    std::fs::write(&path, content).map_err(|e| format!("failed to write file: {e}"))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

#[tauri::command]
fn load_memory_snapshot_meta(json_path: String) -> Result<serde_json::Value, String> {
    let json = std::fs::read_to_string(&json_path)
        .map_err(|e| format!("failed to read snapshot metadata: {e}"))?;
    serde_json::from_str::<serde_json::Value>(&json)
        .map_err(|e| format!("failed to parse snapshot metadata: {e}"))
}

#[tauri::command]
fn read_memory_snapshot_chunk(
    bin_path: String,
    offset: u64,
    length: usize,
) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(&bin_path)
        .map_err(|e| format!("failed to open snapshot binary: {e}"))?;
    file.seek(std::io::SeekFrom::Start(offset))
        .map_err(|e| format!("failed to seek snapshot binary: {e}"))?;

    let mut buf = vec![0u8; length];
    let read = file
        .read(&mut buf)
        .map_err(|e| format!("failed to read snapshot binary: {e}"))?;
    buf.truncate(read);
    Ok(buf)
}

/// Parse CLI args, returning (socket_path, exe_path).
fn parse_args() -> (Option<String>, Option<String>) {
    let args: Vec<String> = std::env::args().collect();
    let mut socket = None;
    let mut exe = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--socket" => {
                socket = args.get(i + 1).cloned();
                i += 2;
            }
            "--exe" => {
                exe = args.get(i + 1).cloned();
                i += 2;
            }
            _ => i += 1,
        }
    }
    (socket, exe)
}

fn main() {
    let (socket_arg, exe_arg) = parse_args();
    let awaiting_executable_drop = socket_arg.is_none() && exe_arg.is_none();

    // Determine socket path: provided explicitly, or generated for a child rine process.
    let socket_path: String = if let Some(s) = socket_arg {
        s
    } else {
        let path = std::env::temp_dir().join(format!("rine-dev-{}.sock", std::process::id()));
        path.to_string_lossy().into_owned()
    };

    tauri::Builder::default()
        .manage(AppState(Mutex::new(StateSnapshot {
            awaiting_executable_drop,
            ..StateSnapshot::default()
        })))
        .manage(RuntimeChildGroup(Mutex::new(None)))
        .setup(move |app| {
            let socket = PathBuf::from(&socket_path);
            let handle = app.handle().clone();
            // The socket listens before any run is handed its path: a busy
            // host that delayed the listener past a child's connect budget
            // streamed no events and parked the receiver forever (issue #94).
            let listener = DevReceiver::listen(&socket).ok();

            let load_executable_item =
                MenuItemBuilder::with_id("load-executable", "Load Executable...")
                    .accelerator("CmdOrCtrl+O")
                    .build(app)?;
            let exit_item = MenuItemBuilder::with_id("exit", "Exit")
                .accelerator("CmdOrCtrl+Q")
                .build(app)?;
            // The executables the dashboard was last told to run, newest
            // first. Every one becomes a menu item whose id is the file
            // itself: the menu handler relaunches with that path.
            let recent_exes = load_recent_exes(app.handle());
            let no_recent_item = MenuItemBuilder::with_id("recent-none", "No recent executables")
                .enabled(false)
                .build(app)?;
            let mut recent_builder = SubmenuBuilder::new(app, "Recent");
            if recent_exes.is_empty() {
                recent_builder = recent_builder.item(&no_recent_item);
            } else {
                for remembered in &recent_exes {
                    let label = PathBuf::from(remembered)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| remembered.clone());
                    let recent_item = MenuItemBuilder::with_id(remembered, label).build(app)?;
                    recent_builder = recent_builder.item(&recent_item);
                }
            }
            let recent_submenu = recent_builder.build()?;
            let file_menu = SubmenuBuilder::new(app, "File")
                .item(&load_executable_item)
                .separator()
                .item(&recent_submenu)
                .separator()
                .item(&exit_item)
                .build()?;
            let menu = MenuBuilder::new(app).item(&file_menu).build()?;
            app.set_menu(menu)?;

            let recent_handle = app.handle().clone();
            let recent_menu = recent_exes.clone();
            app.on_menu_event(move |app, event| match event.id().as_ref() {
                "load-executable" => {
                    if let Err(err) = load_executable_from_file_menu(app) {
                        eprintln!("rine-dev: failed to relaunch from file menu: {err}");
                    }
                }
                "exit" => {
                    // Tauri's own exit path: every exit through the event
                    // loop ends the run's process tree on RunEvent::Exit,
                    // so the guest never outlives its dashboard.
                    app.exit(0);
                }
                // An id naming one of the remembered executables: a Recent
                // pick. Disabled "No recent executables" never fires.
                chosen => {
                    if recent_menu.iter().any(|remembered| remembered == chosen) {
                        if let Err(err) = relaunch_rine_dev_with_exe(&PathBuf::from(chosen)) {
                            eprintln!("rine-dev: failed to relaunch from recent {chosen}: {err}");
                        } else {
                            recent_handle.exit(0);
                        }
                    }
                }
            });

            if let Some(window) = app.get_webview_window("main") {
                let drop_handle = handle.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event
                        && let Some(exe_path) = paths.iter().find(|p| is_exe_path(p))
                    {
                        let should_relaunch = matches!(
                            rfd::MessageDialog::new()
                                .set_title("Relaunch rine-dev?")
                                .set_description(format!(
                                    "Relaunch rine-dev with this executable?\n\n{}",
                                    exe_path.display()
                                ))
                                .set_buttons(rfd::MessageButtons::YesNo)
                                .set_level(rfd::MessageLevel::Info)
                                .show(),
                            rfd::MessageDialogResult::Yes
                        );
                        if !should_relaunch {
                            return;
                        }

                        if let Err(e) = relaunch_rine_dev_with_exe(exe_path) {
                            eprintln!("rine-dev: failed to relaunch from dropped file: {e}");
                            return;
                        }
                        drop_handle.exit(0);
                    }
                });
            }

            // If --exe was provided, spawn rine as a child process with piped output.
            if let Some(ref exe_path) = exe_arg {
                // Every load path — menu, drop, and CLI alike — relaunches
                // this binary with --exe, so the remembered list grows here.
                remember_recent_exe(app.handle(), std::path::Path::new(exe_path));
                // Name the window as soon as we know the executable, so it
                // doesn't flash its bare name before the run reports in.
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.set_title(&run_window_title(std::path::Path::new(exe_path)));
                }
                let exe_path = exe_path.clone();
                let socket_str = socket.to_string_lossy().to_string();

                let rine_bin = std::env::current_exe()
                    .ok()
                    .and_then(|p| {
                        let sibling = p.with_file_name("rine");
                        sibling.is_file().then_some(sibling)
                    })
                    .unwrap_or_else(|| PathBuf::from("rine"));

                let pipe_handle = handle.clone();
                std::thread::spawn(move || {
                    spawn_rine_child(&rine_bin, &exe_path, &socket_str, &pipe_handle);
                });
            }

            // Background thread: receive dev events from rine over the
            // socket, beside the region-map answers the dashboard queries
            // the run for (issue #76, roadmap R8e).
            std::thread::spawn(move || {
                let mut receiver =
                    match listener.map(|listener| DevReceiver::from_listener(listener, &socket)) {
                        Some(Ok(r)) => r,
                        Some(Err(e)) => {
                            eprintln!("rine-dev: failed to bind socket: {e}");
                            return;
                        }
                        None => {
                            eprintln!("rine-dev: failed to bind socket: listen failed");
                            return;
                        }
                    };

                let mut memory_lane = MemoryQueryLane::default();
                loop {
                    match receiver.recv_frame() {
                        Ok(DevFrame::Event(event)) => {
                            // The run streamed alloc/free traffic: the
                            // memory tab renders live region rows from the
                            // query answer, so the rows nudge a refresh of
                            // the lane rather than fold into it.
                            if is_region_traffic(&event) {
                                memory_lane.note_traffic();
                                memory_lane.write_next_query(&mut receiver);
                            }
                            if let Some(state) = handle.try_state::<AppState>() {
                                let mut snap = state.0.lock().unwrap();
                                apply_event(&mut snap, &event);
                            }
                            // A run's PE arrived: the window names the run too.
                            if let DevEvent::PeLoaded { exe_path, .. } = &event
                                && let Some(window) = handle.get_webview_window("main")
                            {
                                let _ = window
                                    .set_title(&run_window_title(std::path::Path::new(exe_path)));
                            }
                            let _ = handle.emit("dev-event", &event);
                        }
                        Ok(DevFrame::Answer(answer)) => {
                            let (id, map) = match answer {
                                QueryAnswer::Answer {
                                    id,
                                    answer: StateAnswer::RegionMap(map),
                                } => (id, map),
                                // A refusal for the lane's own query releases
                                // its slot, so the next traffic nudge asks
                                // again instead of waiting out a stuck query.
                                QueryAnswer::Refused { id, query, reason } => {
                                    if memory_lane.settle_query(id) {
                                        eprintln!(
                                            "rine-dev: region-map query refused: {query}: {reason}"
                                        );
                                    }
                                    continue;
                                }
                                _ => continue,
                            };
                            if memory_lane.settle_query(id) {
                                if let Some(state) = handle.try_state::<AppState>() {
                                    state.0.lock().unwrap().memory_answer = Some(map.clone());
                                }
                                let _ = handle.emit("memory-answer", &map);
                                // Coalesced traffic re-attaches right away,
                                // so the tab never settles on a stale answer.
                                memory_lane.write_next_query(&mut receiver);
                            }
                        }
                        Err(e) => {
                            // The connection closing ends the lane, whether the
                            // run streamed its ProcessExited or died in its entry
                            // point: the socket belongs to the run, so an EOF
                            // beside a dead run is not a fault. Only a broken
                            // channel answers for a fault, and the run's exit
                            // code rides its process wait, not this socket.
                            if e.kind() != std::io::ErrorKind::UnexpectedEof {
                                eprintln!("rine-dev: recv error: {e}");
                            }
                            break;
                        }
                    }
                }

                // Connection closed — the run's process is on its way out, and
                // its exit code lands on the snapshot from the dashboard's wait
                // over it (spawn_rine_child), which is what ends the run row for
                // a run that never named its exit on the socket.
                let _ = handle.emit("rine-disconnected", ());
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            save_memory_dump,
            load_memory_snapshot_meta,
            read_memory_snapshot_chunk
        ])
        .build(tauri::generate_context!())
        .expect("error while running rine-dev")
        .run(|app, event| {
            // Every dashboard exit lands here: the last window closed, an
            // exit menu pick, a relaunch pick. Take the run's whole process
            // tree with it, so a guest never outlives its dashboard.
            if let tauri::RunEvent::Exit = event {
                kill_runtime_child(app);
            }
        });
}

/// The dashboard's region-map refresh lane (issue #76, roadmap R8e):
/// the run's alloc/free traffic nudges a region-map query over the
/// connection the events already ride, and the lane keeps one query in
/// flight at a time, coalescing the traffic that streams behind it so a
/// flood of alloc rows never floods the socket with queries.
#[derive(Default)]
struct MemoryQueryLane {
    next_id: u64,
    pending: Option<u64>,
    dirty: bool,
}

impl MemoryQueryLane {
    /// The row budget a refresh names: capped like the call lane bounds a
    /// long run (issue #47), so one big region map never overflows a frame.
    const MAX_ROWS: usize = 1_000;

    /// The run streamed an alloc or free row.
    fn note_traffic(&mut self) {
        self.dirty = true;
    }

    /// Write the lane's next query frame, when it has one, on the
    /// connection the events ride. A run that streamed its rows fast
    /// closes the connection before a query lands — the x86 helper's
    /// exit shuts the seam beside a short run — and that write failure
    /// rides out through the same connection's next read error, so the
    /// send answers for nothing on its own.
    fn write_next_query(&mut self, receiver: &mut DevReceiver) {
        if let Some((id, query)) = self.next_query() {
            let _ = receiver.send_query(id, &query);
        }
    }

    /// The query frame to write next: none while a query is in flight or
    /// no traffic streamed since the last answer.
    fn next_query(&mut self) -> Option<(u64, StateQuery)> {
        if self.pending.is_some() || !self.dirty {
            return None;
        }
        self.dirty = false;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.pending = Some(id);
        Some((
            id,
            StateQuery::RegionMap {
                max_rows: Self::MAX_ROWS,
            },
        ))
    }

    /// The frame named the query the lane has outstanding — its answer
    /// arrived, or the run refused it. Clears the slot so the next traffic
    /// nudge writes a fresh query. False when the id names a query the lane
    /// never wrote.
    fn settle_query(&mut self, id: u64) -> bool {
        if self.pending == Some(id) {
            self.pending = None;
            true
        } else {
            false
        }
    }
}

/// The rows whose traffic the memory tab renders as live region rows from
/// the region-map answer, rather than folding as events (issue #76, roadmap
/// R8e).
fn is_region_traffic(event: &DevEvent) -> bool {
    matches!(
        event,
        DevEvent::MemoryAllocated { .. } | DevEvent::MemoryFreed { .. }
    )
}

fn is_exe_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("exe"))
        .unwrap_or(false)
}

fn load_executable_from_file_menu(handle: &AppHandle) -> Result<(), String> {
    let exe_path = rfd::FileDialog::new()
        .set_title("Load Windows Executable")
        .add_filter("Windows Executable", &["exe"])
        .pick_file();

    let Some(exe_path) = exe_path else {
        return Ok(());
    };

    if !is_exe_path(&exe_path) {
        return Err("selected file is not a .exe".to_string());
    }

    relaunch_rine_dev_with_exe(&exe_path)?;
    handle.exit(0);
    Ok(())
}

/// Start the executable this dashboard was handed, in this very process: a
/// dashboard launched from a terminal keeps its place in that terminal — the
/// shell's job, its stdio, its process group — so the window closing ends the
/// process the user started, instead of leaving a second rine-dev holding the
/// terminal after the window the user sees is gone.
fn relaunch_rine_dev_with_exe(exe_path: &std::path::Path) -> Result<(), String> {
    let dev_bin = std::env::current_exe()
        .map_err(|e| format!("failed to resolve current executable: {e}"))?;
    let program = named_path(dev_bin.as_os_str())?;
    let exe = named_path(exe_path.as_os_str())?;
    let argv: [*const c_char; 4] = [
        program.as_ptr(),
        c"--exe".as_ptr(),
        exe.as_ptr(),
        std::ptr::null(),
    ];

    // SAFETY: every entry of argv names a C string this call keeps alive, and
    // argv ends in the null pointer execv asks for. execv never returns when
    // it succeeds: this process becomes the new rine-dev.
    let failure = unsafe { libc::execv(program.as_ptr(), argv.as_ptr()) };
    if failure == 0 {
        return Ok(());
    }
    Err(format!(
        "failed to exec {}: {}",
        dev_bin.display(),
        std::io::Error::last_os_error()
    ))
}

/// One path as a C string, its bytes taken straight from the OS spelling.
fn named_path(path: &std::ffi::OsStr) -> Result<CString, String> {
    CString::new(path.as_bytes())
        .map_err(|e| format!("failed to name {}: {e}", path.to_string_lossy()))
}

/// How many executables the File menu keeps under Recent.
const MAX_RECENT_EXES: usize = 8;

/// Where the remembered executables live, beside the dashboard's other
/// app state.
fn recent_exes_file(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("recent_exes.json"))
}

/// The remembered spelling of an executable: canonical so the same file
/// entered under different working directories or spellings stays one
/// entry, and with the Windows verbatim prefix trimmed when
/// `canonicalize` hands one back.
fn displayable_exe(exe: &std::path::Path) -> PathBuf {
    let canonical = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    let text = canonical.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(trimmed) => PathBuf::from(trimmed),
        None => canonical,
    }
}

/// The executables the File menu remembers, newest first.
fn load_recent_exes(app: &AppHandle) -> Vec<String> {
    let Ok(path) = recent_exes_file(app) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// Move an executable to the front of the remembered list, dropping any
/// older entry for the same file and cutting the tail past the cap.
fn remember_recent_exe(app: &AppHandle, exe: &std::path::Path) {
    let Ok(path) = recent_exes_file(app) else {
        return;
    };
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let key = displayable_exe(exe).to_string_lossy().into_owned();
    let mut recents = load_recent_exes(app);
    recents.retain(|remembered| *remembered != key);
    recents.insert(0, key);
    recents.truncate(MAX_RECENT_EXES);
    if let Ok(json) = serde_json::to_string_pretty(&recents) {
        let _ = std::fs::write(&path, json);
    }
}

/// The window title of a running executable: the dashboard names itself
/// until a run's PE loads, then it names the run beside itself.
fn run_window_title(exe: &std::path::Path) -> String {
    let name = exe
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe.to_string_lossy().into_owned());
    format!("rine-dev - {name}")
}

/// Spawn a runtime child process, piping stdout/stderr.
fn spawn_rine_child(
    rine_bin: &std::path::Path,
    exe_path: &str,
    socket_path: &str,
    handle: &tauri::AppHandle,
) {
    let mut cmd = Command::new(rine_bin);
    cmd.env("RINE_DEV_SOCKET", socket_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg("--dev")
        .arg(exe_path)
        // The runtime child leads its own process group, so the whole tree
        // it spawns — the x86 helper beside a 64-bit launcher — is one
        // killpg away when the dashboard closes, keeping the guest from
        // outliving its dashboard.
        .process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "rine-dev: failed to spawn rine ({}): {e}",
                rine_bin.display()
            );
            return;
        }
    };

    if let Some(group) = handle.try_state::<RuntimeChildGroup>() {
        *group.0.lock().unwrap() = Some(child.id() as i32);
    }

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    // Forward stdout lines.
    let h1 = handle.clone();
    let stdout_thread = std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stdout);
        for line in reader.split(b'\n') {
            match line {
                Ok(data) => {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    let text_nl = format!("{text}\n");
                    if let Some(state) = h1.try_state::<AppState>() {
                        state.0.lock().unwrap().stdout.push_str(&text_nl);
                    }
                    let _ = h1.emit(
                        "dev-event",
                        &DevEvent::OutputData {
                            stream: OutputStream::Stdout,
                            data: text_nl,
                        },
                    );
                }
                Err(_) => break,
            }
        }
    });

    // Forward stderr lines.
    let h2 = handle.clone();
    let stderr_thread = std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stderr);
        for line in reader.split(b'\n') {
            match line {
                Ok(data) => {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    let text_nl = format!("{text}\n");
                    if let Some(state) = h2.try_state::<AppState>() {
                        state.0.lock().unwrap().stderr.push_str(&text_nl);
                    }
                    let _ = h2.emit(
                        "dev-event",
                        &DevEvent::OutputData {
                            stream: OutputStream::Stderr,
                            data: text_nl,
                        },
                    );
                }
                Err(_) => break,
            }
        }
    });

    let _ = stdout_thread.join();
    let _ = stderr_thread.join();

    // The run's own exit is what closes it for the dashboard: a run that
    // streamed its ProcessExited named its code on the socket, and one that
    // died in its entry point — a fault, or an import the launcher refused —
    // leaves the run row open otherwise.
    match child.wait() {
        Ok(status) => name_run_exit(handle, run_exit_code(status)),
        Err(e) => eprintln!("rine-dev: failed to wait for the run: {e}"),
    }
}

/// The run's exit code, spelled the way a shell spells a signal: 128 + the
/// signal for a run the OS killed.
fn run_exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Name on the snapshot, and on the dashboard, how the run ended, unless the
/// run already said so itself over the dev socket.
fn name_run_exit(handle: &tauri::AppHandle, exit_code: i32) {
    let Some(state) = handle.try_state::<AppState>() else {
        return;
    };
    let mut snap = state.0.lock().unwrap();
    if snap.exited.is_some() {
        return;
    }
    apply_event(&mut snap, &DevEvent::ProcessExited { exit_code });
    drop(snap);
    let _ = handle.emit("dev-event", &DevEvent::ProcessExited { exit_code });
}

fn apply_event(snap: &mut StateSnapshot, event: &DevEvent) {
    match event {
        DevEvent::PeLoaded {
            exe_path,
            architecture,
            image_base,
            image_size,
            entry_rva,
            relocation_delta,
            sections,
        } => {
            snap.pe = Some(PeInfo {
                exe_path: exe_path.clone(),
                architecture: architecture.clone(),
                image_base: *image_base,
                image_size: *image_size,
                entry_rva: *entry_rva,
                relocation_delta: *relocation_delta,
                sections: sections.clone(),
            });
        }
        DevEvent::ConfigLoaded {
            config_path,
            windows_version,
            environment_overrides,
        } => {
            snap.config = Some(ConfigInfo {
                config_path: config_path.clone(),
                windows_version: windows_version.clone(),
                environment_overrides: environment_overrides.clone(),
            });
        }
        DevEvent::ImportsResolved {
            summaries,
            total_resolved,
            total_partial,
            total_stubbed,
            total_unimplemented,
        } => {
            snap.imports = Some(ImportsInfo {
                summaries: summaries.clone(),
                total_resolved: *total_resolved,
                total_partial: *total_partial,
                total_stubbed: *total_stubbed,
                total_unimplemented: *total_unimplemented,
            });
        }
        DevEvent::DllRegistryMetrics {
            registered_dlls,
            loaded_dlls,
            name_lookups,
            ordinal_lookups,
            lazy_loads,
            cache_hits,
        } => {
            snap.dll_registry_metrics = Some(rine_dev_lib::DllRegistryMetricsInfo {
                registered_dlls: *registered_dlls,
                loaded_dlls: *loaded_dlls,
                name_lookups: *name_lookups,
                ordinal_lookups: *ordinal_lookups,
                lazy_loads: *lazy_loads,
                cache_hits: *cache_hits,
            });
        }
        DevEvent::ProcessExited { exit_code } => {
            snap.exited = Some(*exit_code);
        }
        DevEvent::OutputData { stream, data } => match stream {
            OutputStream::Stdout => snap.stdout.push_str(data),
            OutputStream::Stderr => snap.stderr.push_str(data),
        },
        DevEvent::HandleCreated {
            handle,
            kind,
            detail,
        } => {
            snap.handles.push(rine_dev_lib::HandleInfo {
                handle: *handle,
                kind: kind.clone(),
                detail: detail.clone(),
                closed: false,
            });
        }
        DevEvent::HandleClosed { handle } => {
            if let Some(h) = snap.handles.iter_mut().find(|h| h.handle == *handle) {
                h.closed = true;
            }
        }
        DevEvent::ThreadCreated {
            handle,
            thread_id,
            entry_point,
        } => {
            snap.threads.push(rine_dev_lib::ThreadInfo {
                handle: *handle,
                thread_id: *thread_id,
                entry_point: *entry_point,
                exit_code: None,
            });
        }
        DevEvent::ThreadExited {
            thread_id,
            exit_code,
        } => {
            if let Some(t) = snap.threads.iter_mut().find(|t| t.thread_id == *thread_id) {
                t.exit_code = Some(*exit_code);
            }
        }
        DevEvent::TlsAllocated { index } => {
            snap.tls_slots.push(*index);
        }
        DevEvent::TlsFreed { index } => {
            snap.tls_slots.retain(|i| i != index);
        }
        // The memory tab renders the region-map answer, not these rows:
        // the alloc/free traffic only nudges the query (issue #76,
        // roadmap R8e). The same is true of the windows and GDI objects
        // answers, which the state provider folds from this traffic rather
        // than from a snapshot table (issue #79, roadmap R8h).
        DevEvent::MemoryAllocated { .. } | DevEvent::MemoryFreed { .. } => {}
        DevEvent::ObjectSelected { .. } => {}
        DevEvent::MemorySnapshotReady {
            json_path,
            bin_path,
            ..
        } => {
            // The bytes lane stays file-backed: this row names the manifest
            // and blob paths the dashboard's hex viewer later opens through
            // `load_memory_snapshot_meta` and `read_memory_snapshot_chunk`.
            snap.memory_snapshot = Some(rine_dev_lib::MemorySnapshotInfo {
                json_path: json_path.clone(),
                bin_path: bin_path.clone(),
            });
        }
        DevEvent::DialogOpened {
            api,
            theme,
            native_backend,
            windows_theme,
        } => {
            snap.dialog_calls.push(rine_dev_lib::DialogCallInfo {
                phase: "opened".to_owned(),
                api: api.clone(),
                theme: theme.clone(),
                native_backend: native_backend.clone(),
                windows_theme: windows_theme.clone(),
                success: None,
                error_code: None,
                selected_path: None,
            });
        }
        DevEvent::DialogResult {
            api,
            theme,
            native_backend,
            windows_theme,
            success,
            error_code,
            selected_path,
        } => {
            snap.dialog_calls.push(rine_dev_lib::DialogCallInfo {
                phase: "result".to_owned(),
                api: api.clone(),
                theme: theme.clone(),
                native_backend: native_backend.clone(),
                windows_theme: windows_theme.clone(),
                success: Some(*success),
                error_code: Some(*error_code),
                selected_path: selected_path.clone(),
            });
        }
        DevEvent::ApiCall {
            dll,
            name,
            maturity,
            args,
            retval,
            thread_id,
        } => {
            // The wrapper streamed this call through a plugin export: fold
            // it into the call lane the Calls tab renders, in socket order.
            // A long run grows the lane without bound, so the oldest rows
            // fall off the front (issue #47).
            snap.calls.push(ApiCallInfo {
                dll: dll.clone(),
                name: name.clone(),
                maturity: maturity.clone(),
                args: args.clone(),
                retval: *retval,
                thread_id: *thread_id,
            });
            if snap.calls.len() > MAX_RECORDED_CALLS {
                snap.calls.drain(..snap.calls.len() - MAX_RECORDED_CALLS);
            }
        }
        DevEvent::FaultRecord { record } => {
            // The dashboard keeps every fault the dispatcher named, in the
            // order the fault stage streamed them.
            snap.fault_records.push(record.clone());
        }
        DevEvent::ChildExited { .. } => {
            // The state provider stamps its child rows from this traffic;
            // the dashboard itself shows no child pane yet.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MemoryQueryLane;
    use rine_channel::StateQuery;

    #[test]
    fn the_first_memory_traffic_opens_a_region_map_query_and_more_coalesces_behind_it() {
        let mut lane = MemoryQueryLane::default();
        lane.note_traffic();
        let (id, query) = lane
            .next_query()
            .expect("the first row opens a refresh query");
        assert_eq!(
            query,
            StateQuery::RegionMap {
                max_rows: MemoryQueryLane::MAX_ROWS
            },
            "the refresh names the region-map query with the lane's row budget"
        );

        lane.note_traffic();
        assert!(
            lane.next_query().is_none(),
            "rows streamed behind a query in flight coalesce into it"
        );

        assert!(
            lane.settle_query(id),
            "the lane takes the answer its own query asked for"
        );
        let (again, _) = lane
            .next_query()
            .expect("the coalesced traffic re-attaches a query right away");
        assert_ne!(again, id, "the re-attached query rides a fresh id");
    }

    #[test]
    fn a_refusal_settles_the_lane_so_the_next_traffic_nudge_asks_again() {
        let mut lane = MemoryQueryLane::default();
        lane.note_traffic();
        let (id, _) = lane
            .next_query()
            .expect("the nudge opened a query for the lane");

        // The run refused the query: the lane releases the slot rather than
        // waiting out a query that never answers.
        assert!(
            lane.settle_query(id),
            "a refusal for the lane's own id settles it"
        );
        lane.note_traffic();
        let (again, _) = lane
            .next_query()
            .expect("the lane asks again after a refusal");
        assert_ne!(again, id, "the retry rides a fresh id");
    }

    #[test]
    fn the_lane_writes_no_query_without_traffic_and_answers_no_foreign_id() {
        let mut lane = MemoryQueryLane::default();
        assert!(
            lane.next_query().is_none(),
            "no memory traffic means no query"
        );

        lane.note_traffic();
        let (id, _) = lane
            .next_query()
            .expect("the nudge opened a query for the lane");
        assert!(
            !lane.settle_query(id.wrapping_add(1)),
            "an answer for an id the lane never wrote is not the lane's"
        );
        assert!(lane.settle_query(id), "the lane's own id still answers");
        assert!(
            lane.next_query().is_none(),
            "traffic that arrived answered stays quiet after its answer"
        );
    }
}
