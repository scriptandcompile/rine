//! Issue #66 (roadmap R7b): the typed session is the one entry point a
//! driver calls, and it hands back typed errors before any process exits.
//! This lane drives the session in-process — the process-seam lanes already
//! pin the CLI spelling of the same engine.
//!
//! Issue #67 (roadmap R7c) adds the embedded consumer's callback: a session
//! with a dev-event sink streams every structured event — the dashboard's
//! rows, the recording wrapper's `ApiCall` rows with their maturity tags,
//! the fault record a crashing guest leaves — to the sink with no dev
//! socket in the picture. Because a session's run claims the process and
//! diverges into the guest, each embedded session runs in its own re-exec'd
//! process: the parent test spawns this same test binary once per session,
//! the child drives the session with a typed config, an explicit
//! destination and the callback, and the parent asserts the events that
//! arrived, the record that landed, and the process's exit code. A third
//! re-exec registers the dashboard socket beside the callback, where one
//! fan-out answers every event on both sinks. Any in-process embed test
//! touching the shared statics serializes behind the module-level
//! `SESSION_PROCESS` mutex below, per the interim global-state rule
//! (roadmap R10 lifts the guard once the registries live inside the
//! session).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rine::session::{GuestSession, SessionError};
use rine_channel::DevEvent;
use rine_types::config::{AppConfig, ProviderEntry};
use rine_types::fault_record::EXCEPTION_ACCESS_VIOLATION;
use rine_types::run_record::{self, Destination, SCHEMA_TAG};

/// The interim global-state rule: a session run stages process-wide
/// registries, and the global dev hook slot takes one hook per process, so
/// in-process session tests serialize behind this mutex.
static SESSION_PROCESS: Mutex<()> = Mutex::new(());

/// The child test's name, spelled as the `--exact` filter the parent's
/// re-exec passes this same test binary.
const CHILD_TEST: &str = "embedded_session_child_run";

// ─────────────────────────────────────────────────────────────────────────
// Lane paths: the same spellings the integration common resolves.
// ─────────────────────────────────────────────────────────────────────────

fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("could not find workspace root")
        .to_path_buf()
}

fn fixture_arch() -> &'static str {
    match std::env::var("RINE_FIXTURE_ARCH") {
        Ok(value) if value.eq_ignore_ascii_case("x86") => "x86",
        Ok(value) if value.eq_ignore_ascii_case("x64") => "x64",
        Ok(value) => panic!("unsupported RINE_FIXTURE_ARCH `{value}`; expected `x64` or `x86`"),
        Err(_) => "x64",
    }
}

fn fixture_path(name: &str) -> PathBuf {
    let path = workspace_root()
        .join("tests/fixtures/bin")
        .join(fixture_arch())
        .join(format!("{name}.exe"));
    assert!(
        path.exists(),
        "fixture not found for arch `{}`: {}\nRun `tests/build_fixtures.sh` to build fixtures.",
        fixture_arch(),
        path.display()
    );
    path
}

/// The v2 override provider `.so` this lane's typed config registers: its
/// entries ride the recording wrapper across the hook lane (issue #63).
fn override_provider_library() -> PathBuf {
    let path = workspace_root().join("target/debug/libfixture_override_provider.so");
    assert!(
        path.exists(),
        "fixture override provider library not found: {}\nRun \
         `scripts/build-integration-prereqs.sh` to build fixtures.",
        path.display()
    );
    path
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{ts}"));
    std::fs::create_dir_all(&dir).expect("failed to create temp dir");
    dir
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #66: the in-process refusal seams, unchanged.
// ─────────────────────────────────────────────────────────────────────────

/// The bytes a probe reads and answers as AMD64: the session refuses the run
/// before it maps anything, so the loader never executes these bytes.
fn write_minimal_probe_pe64(path: &Path) {
    let mut bytes = vec![0u8; 0x90];
    bytes[0..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&(0x80u32).to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    bytes[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
    std::fs::write(path, bytes).expect("a minimal probe PE64 image");
}

#[test]
fn a_typed_session_run_refuses_a_hermetic_run_without_a_destination_and_then_refuses_the_process_second_attempt()
 {
    // The interim global-state rule: this run claims the process's
    // session slot and mutates the environment, so it serializes beside
    // every other in-process embed test.
    let _lane = SESSION_PROCESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let dir = std::env::temp_dir().join("embed-session");
    std::fs::create_dir_all(&dir).expect("a lane temp dir");
    let guest = dir.join("embed_lane.exe");
    write_minimal_probe_pe64(&guest);

    // Redirect the app state tree into a fresh home: a hermetic run sees it
    // not at all (issue #50), and a refused run creates none of it.
    let home = dir.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    // SAFETY: the mutex serializes every session test in this target, so no
    // other session test races the environment.
    unsafe { std::env::set_var("HOME", &home) };

    // A typed config opts the run into the hermetic-runs contract: the app
    // state directory is never a fallback, so the destination input must
    // name the record's place outright (issue #50). The refusal names the
    // same diagnostic the CLI run prints.
    let error = GuestSession::new(&guest)
        .with_config(AppConfig::default())
        .run()
        .expect_err("a hermetic session with no destination is refused");
    assert!(
        matches!(error, SessionError::NoRunRecordDestination),
        "the missing destination refuses the run, not something else: {error}"
    );
    assert!(
        run_record::no_destination_diagnostic().contains(run_record::DESTINATION_ENV),
        "the refusal names the destination spelling a driver can set"
    );

    // The refusal wrote no state: nothing `ConfigManager` creates for a
    // plain run may exist yet. The process-seam lane
    // `run_record::a_hermetic_run_persists_no_state` pins the CLI spelling
    // of the same rule.
    assert_no_state_written(&home);

    // A process that ran a guest never runs a second one: the attempt is
    // rejected by name, with the first run's guest named back. The
    // registries a run stages are process-wide until roadmap R10 moves
    // them per-session.
    let error = GuestSession::new(&guest)
        .with_config_file(dir.join("embed_lane.toml"))
        .with_run_record_destination(Destination::Stdout)
        .run()
        .expect_err("a second session run in one process is rejected");
    assert!(
        matches!(error, SessionError::GuestAlreadyRan { ref first_run, .. } if *first_run == guest),
        "the second attempt answers with the named error, not {error}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The state tree the refused typed run must never have written: the
/// state root under the lane home, and the per-app directory it would hold.
fn assert_no_state_written(home: &Path) {
    assert!(
        !home.join(".rine").exists(),
        "a hermetic typed run whose destination is missing creates no state root"
    );
    for root in [".config", ".local", ".wine"] {
        let path = home.join(root);
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("the lane home should be readable: {e}"),
        };
        let leftovers: Vec<String> = entries
            .map(|entry| {
                entry
                    .expect("a readable state dir")
                    .file_name()
                    .to_string_lossy()
                    .into()
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "the refused typed run wrote state under {path:?}: {leftovers:?}"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #67: the embedded session's dev-event callback, self-re-exec lane.
// ─────────────────────────────────────────────────────────────────────────

/// The child side of the re-exec lane: the parent spawns this test in a
/// fresh process per embedded session, naming the run inputs in the
/// environment. The session arrives with a typed config, an explicit
/// record destination, and the callback on the event-sink seam; its run
/// diverges into the guest, so the child's own exit carries the guest's
/// exit code.
#[test]
fn embedded_session_child_run() {
    // The interim global-state rule: the run stages process-wide
    // registries and takes the process's one slot for the global dev
    // hook, so this serializes beside every other in-process embed test —
    // the case it matters is the harness running this lane directly
    // beside its siblings, where each touches the same statics.
    let _lane = SESSION_PROCESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let Some(guest) = std::env::var_os("RINE_EMBED_CHILD_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record =
        std::env::var_os("RINE_EMBED_CHILD_RECORD").expect("the parent names the record's place");
    let provider =
        std::env::var_os("RINE_EMBED_CHILD_PROVIDER").expect("the parent names the provider .so");
    let events_file =
        std::env::var_os("RINE_EMBED_CHILD_EVENTS").expect("the parent names the events lane");

    // The callback: every structured dev event, serialized as it arrives,
    // reaches the lane's events file before the guest's exit ends us.
    let events = Mutex::new(std::io::BufWriter::new(
        std::fs::File::create(&events_file).expect("the events lane is writable"),
    ));
    let sink = move |event: DevEvent| {
        let mut events = events.lock().expect("the callback lane is unwinding");
        serde_json::to_writer(&mut *events, &event).expect("a dev event serializes");
        events.write_all(b"\n").expect("the event line lands");
        events.flush().expect("the line reaches the file before the guest's exit");
    };

    // The whole AppConfig arrives as data (issue #66's hermetic lane), and
    // with it the v2 override provider whose entries ride the recording
    // wrapper: the callback's ApiCall rows carry the hook-lane tags beside
    // the built-in lanes' (issue #63, roadmap R6).
    let mut config = AppConfig::default();
    config.dll.search_order = vec!["kernel32.dll".to_owned()];
    config.dll.providers.push(ProviderEntry {
        so: PathBuf::from(provider),
        dll_names: vec!["kernel32.dll".to_owned()],
    });

    let error = GuestSession::new(guest)
        .with_config(config)
        .with_run_record_destination(Destination::File(PathBuf::from(record)))
        .with_dev_event_sink(sink)
        .run()
        .expect_err("the run diverges into the guest: the guest's exit ends the process");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One embedded session per re-exec: the child is this same test binary,
/// asked for the child test by name. The environment carries the run
/// inputs, and `dev_socket` names the dashboard socket beside the
/// callback when the lane registers both sinks. Nothing else in the
/// environment names a dev socket: the parent cleared the lane's
/// environment so the plain callback lane runs with none.
fn spawn_embed_child(
    guest: &Path,
    provider: &Path,
    record: &Path,
    events_file: &Path,
    home: &Path,
    dev_socket: Option<&Path>,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        // The launcher finds its built-in plugin `.so` files from the
        // executable's directory first, which holds none for a test binary
        // re-exec'd from the deps tree: point the plugin-dir knob at the
        // workspace's debug directory instead.
        .env("RINE_PLUGIN_DIR", workspace_root().join("target/debug"))
        .env("RINE_EMBED_CHILD_GUEST", guest)
        .env("RINE_EMBED_CHILD_PROVIDER", provider)
        .env("RINE_EMBED_CHILD_RECORD", record)
        .env("RINE_EMBED_CHILD_EVENTS", events_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    if let Some(socket) = dev_socket {
        child.env("RINE_DEV_SOCKET", socket);
    }
    child.output().expect("re-exec the test binary for one embedded session")
}

/// Every event the re-exec'd child's callback received, in the order the
/// run streamed it.
fn read_events(events_file: &Path) -> Vec<DevEvent> {
    std::fs::read_to_string(events_file)
        .expect("the callback's events lane was written")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a dev event round-trips"))
        .collect()
}

/// The maturity tags carried by one DLL export's `ApiCall` rows, in the
/// order the run streamed them.
fn api_call_tags(events: &[DevEvent], want_dll: &str, want_name: &str) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            DevEvent::ApiCall { dll, name, maturity, .. } if dll == want_dll && name == want_name => {
                Some(maturity.clone())
            }
            _ => None,
        })
        .collect()
}

/// The parent side: re-exec this test binary once per embedded session,
/// then assert the events the child's callback received, the record the
/// session's destination took, and the guest's exit code off the process.
/// The parent drives no session itself, so it needs no mutex — it only
/// spawns children and reads files.
#[test]
fn an_embedded_x64_session_streams_its_dev_events_to_a_callback_and_lands_its_record() {
    // The embedded x64 session answers with the launcher's own loader; the
    // x86 harness's guests route to the helper runtime, where the callback
    // seam does not stream in-process yet.
    if fixture_arch() != "x64" {
        return;
    }

    let lane = unique_temp_dir("embed-session-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("override_provider");
    let provider = override_provider_library();

    // The plain callback lane: one embedded session with no dev socket
    // anywhere in the child's environment.
    let record = lane.join("run.json");
    let events_file = lane.join("events.jsonl");
    let child = spawn_embed_child(&guest, &provider, &record, &events_file, &home, None);

    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    // The process's exit code: the child never runs a second leg, so the
    // exit code the guest left stands as the child's own.
    assert_eq!(
        child.status.code(),
        Some(0),
        "the embedded run's exit code is the guest's, stderr:\n{stderr}"
    );

    let events = read_events(&events_file);
    assert!(
        !events.is_empty(),
        "the callback received the run's dev events, stderr:\n{stderr}"
    );

    // The dashboard's structured rows reach the callback with no socket.
    assert!(
        events.iter().any(|event| matches!(
            event,
            DevEvent::PeLoaded { exe_path, architecture, .. }
                if exe_path == &guest.to_string_lossy().into_owned()
                    && architecture.contains("64-bit")
        )),
        "the callback received the x64 guest's PeLoaded row"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DevEvent::ConfigLoaded { .. })),
        "the callback received the ConfigLoaded row"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DevEvent::ImportsResolved { .. })),
        "the callback received the ImportsResolved row"
    );
    // Thread lifecycle rows ride the global dev hook the callback installed.
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DevEvent::ThreadCreated { handle, .. } if *handle == -2)),
        "the callback received the main thread's lifecycle row"
    );

    // The recording wrapper's ApiCall rows, with maturity tags: the
    // override provider's entries ride the hook lane, and the built-ins it
    // left standing still record beside them.
    let get_version = api_call_tags(&events, "kernel32.dll", "GetVersion");
    assert_eq!(
        get_version.as_slice(),
        ["override", "override"],
        "the guest's wrapped GetVersion calls tag the override lane"
    );
    let mut process_ids = api_call_tags(&events, "kernel32.dll", "GetCurrentProcessId");
    process_ids.sort();
    assert_eq!(
        process_ids,
        ["implemented", "implemented", "override", "override"],
        "the ordinal override lane and the built-ins it left standing both record"
    );

    // The record the explicit destination took: the session's run staged
    // it, and the guest's exit seam wrote it.
    let landed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record).expect("the record landed"))
            .expect("the record is JSON");
    assert_eq!(landed["schema"], SCHEMA_TAG, "the record carries its schema tag");
    assert_eq!(
        landed["guest"]["path"],
        guest.to_string_lossy().as_ref(),
        "the record names the guest the session ran"
    );

    // The fault lane: a second embedded session, this guest crashing on a
    // named access violation. Its record row streams to the same callback,
    // and the child's exit keeps 128 + SIGSEGV.
    let fault_guest = fixture_path("fault_access_violation");
    let fault_record = lane.join("fault-run.json");
    let fault_events_file = lane.join("fault-events.jsonl");
    let fault_child = spawn_embed_child(
        &fault_guest,
        &provider,
        &fault_record,
        &fault_events_file,
        &home,
        None,
    );
    let fault_stderr = String::from_utf8_lossy(&fault_child.stderr).into_owned();
    assert_eq!(
        fault_child.status.code(),
        Some(139),
        "the faulting embedded run's exit code is the guest's, stderr:\n{fault_stderr}"
    );
    let fault_events = read_events(&fault_events_file);
    assert!(
        fault_events.iter().any(|event| matches!(
            event,
            DevEvent::FaultRecord { record } if record.exception_code == EXCEPTION_ACCESS_VIOLATION
        )),
        "the callback received the access violation's fault record, stderr:\n{fault_stderr}"
    );

    // Both sinks at once: a third embedded session registering the
    // dashboard socket beside the callback. One fan-out answers each event
    // on both sinks — the socket never saw the callback before this lane.
    let socket = lane.join("dev.sock");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::bind(&socket).expect("a bound dev socket");
            receiver
                .into_stream()
                .filter_map(|event| event.ok())
                .collect::<Vec<_>>()
        }
    });
    for _ in 0..250 {
        if socket.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        socket.exists(),
        "the lane's receiver thread bound its dev socket before the child ran"
    );
    let both_record = lane.join("both-run.json");
    let both_events_file = lane.join("both-events.jsonl");
    let both = spawn_embed_child(
        &guest,
        &provider,
        &both_record,
        &both_events_file,
        &home,
        Some(&socket),
    );
    let both_stderr = String::from_utf8_lossy(&both.stderr).into_owned();
    assert_eq!(
        both.status.code(),
        Some(0),
        "the both-sinks run's exit code is the guest's, stderr:\n{both_stderr}"
    );
    let socket_events = receiver.join().expect("the receiver thread's socket events");

    // The callback kept its stream with the socket beside it...
    let callback_events = read_events(&both_events_file);
    let pe_loaded_on_both = |events: &[DevEvent]| {
        events.iter().any(|event| matches!(
            event,
            DevEvent::PeLoaded { exe_path, .. } if exe_path == &guest.to_string_lossy().into_owned()
        ))
    };
    assert!(
        pe_loaded_on_both(&callback_events),
        "the callback kept receiving with the socket beside it, stderr:\n{both_stderr}"
    );
    // ...and the socket received what it always did: the same structured
    // rows, and the hook-routed ApiCall rows the fan-out feeds it.
    assert!(
        pe_loaded_on_both(&socket_events),
        "the dashboard socket received the guest's PeLoaded row beside the callback"
    );
    let socket_get_version = api_call_tags(&socket_events, "kernel32.dll", "GetVersion");
    assert_eq!(
        socket_get_version.as_slice(),
        ["override", "override"],
        "the socket received the same override-lane ApiCall rows the callback kept"
    );
    assert_eq!(
        api_call_tags(&callback_events, "kernel32.dll", "GetVersion").as_slice(),
        ["override", "override"],
        "the callback received the same override-lane ApiCall rows the socket kept"
    );
}
