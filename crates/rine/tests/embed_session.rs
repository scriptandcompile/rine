//! Issue #66 (roadmap R7b): the typed session is the one entry point a
//! driver calls, and it hands back typed errors before any process exits.
//! This lane drives the session in-process — the process-seam lanes already
//! pin the CLI spelling of the same engine.
//!
//! Issue #67 (roadmap R7c) adds the embedded consumer's callback: a session
//! with a dev-event sink streams every structured event — the dashboard's
//! rows, the recording wrapper's `ApiCall` rows with their maturity tags,
//! the fault record a crashing guest leaves — to the sink with no dev
//! socket in the picture. Because a session's run diverges into the guest
//! and ends the process at the exit seam, each embedded session runs in
//! its own re-exec'd
//! process: the parent test spawns this same test binary once per session,
//! the child drives the session with a typed config, an explicit
//! destination and the callback, and the parent asserts the events that
//! arrived, the record that landed, and the process's exit code. A third
//! re-exec registers the dashboard socket beside the callback, where one
//! fan-out answers every event on both sinks. Any in-process embed test
//! that mutates the process environment or installs the process's one
//! global dev hook serializes behind the module-level `SESSION_PROCESS`
//! mutex below. Those are the only pieces of process-wide state a session
//! run touches: every registry it stages lives inside its bundle
//! (docs/singleton-inventory.md).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rine::session::{GuestSession, SessionError};
use rine_channel::{DevEvent, StateQuery};
use rine_types::config::{AppConfig, ProviderEntry};
use rine_types::fault_record::EXCEPTION_ACCESS_VIOLATION;
use rine_types::run_record::{self, Destination, SCHEMA_TAG};

/// The keeps that stay process-wide: a session run mutates the process
/// environment and installs the process's one global dev hook, so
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

/// The plugin .so directory the re-exec'd child's run reads: the launcher
/// finds its built-in plugin `.so` files from the executable's directory
/// first, which holds none for a test binary re-exec'd from the deps tree,
/// so the lane names the workspace's build directory outright. An x86 guest
/// loads the i686 providers, which live under the i686 target directory:
/// pointing the x86 leg at `target/debug` would answer through whichever
/// staged `librine32_*.so` copy sits there, stale or not.
fn plugin_dir_for_arch() -> PathBuf {
    if fixture_arch() == "x86" {
        workspace_root().join("target/i686-unknown-linux-gnu/debug")
    } else {
        workspace_root().join("target/debug")
    }
}

/// The fixture override provider `.so` for the lane's arch: an x86 session
/// hands it to the i686 helper runtime, which dlopens it beside its own
/// plugin copies, and the x64 session registers the host build.
fn override_provider_library() -> PathBuf {
    let path = plugin_dir_for_arch().join("libfixture_override_provider.so");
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

/// The 32-bit helper runtime an x86 guest needs beside the session: the
/// same path the integration harness resolves, and the reason the lane's
/// x86 leg fails with a named diagnostic when the pre-req script never ran.
fn x86_helper() -> Option<PathBuf> {
    let candidate = workspace_root().join("target/i686-unknown-linux-gnu/debug/rine32");
    candidate.exists().then_some(candidate)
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
fn a_typed_session_run_refuses_a_hermetic_run_without_a_destination_and_still_runs_the_second_attempt()
 {
    // This attempt mutates the process environment, so it serializes
    // beside every other in-process embed test.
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

    // The failed attempt handed the process no state (issue #93, roadmap
    // R10: the registries live in the session's bundle, retired with the
    // session that installed them): the attempt that follows runs and
    // installs its own fresh bundle, and fails where a missing config
    // file fails — at the config load, not at a named refusal.
    let error = GuestSession::new(&guest)
        .with_config_file(dir.join("embed_lane.toml"))
        .with_run_record_destination(Destination::Stdout)
        .run()
        .expect_err("the process still runs the second attempt");
    assert!(
        matches!(error, SessionError::Config(_)),
        "the second attempt reaches the config load, not a refusal: {error}"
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
    // The one global dev hook: the run installs the process's only slot,
    // so this serializes beside every other in-process embed test — the
    // case it matters is the harness running this lane directly
    // beside its siblings, where each touches the one hook slot.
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
        events
            .flush()
            .expect("the line reaches the file before the guest's exit");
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
        // architecture's build directory instead. An x86 session's helper
        // runtime reads its providers from the i686 directory.
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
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
    // An x86 embedded session dispatches the guest to the helper runtime,
    // and the test binary's directory holds no `rine32` beside it: name the
    // helper the way the integration harness names it.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    if let Some(socket) = dev_socket {
        child.env("RINE_DEV_SOCKET", socket);
    }
    child
        .output()
        .expect("re-exec the test binary for one embedded session")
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
            DevEvent::ApiCall {
                dll,
                name,
                maturity,
                ..
            } if dll == want_dll && name == want_name => Some(maturity.clone()),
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
    assert_eq!(
        landed["schema"], SCHEMA_TAG,
        "the record carries its schema tag"
    );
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
    let socket_events = receiver
        .join()
        .expect("the receiver thread's socket events");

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

// ─────────────────────────────────────────────────────────────────────────
// Issue #69 (roadmap R7e): the embedded x86 session keeps the helper
// runtime, owns a private dev socket beside the callback, and forwards the
// helper's follow-up stream into it.
// ─────────────────────────────────────────────────────────────────────────

/// The parent side: re-exec this test binary once per embedded x86 session,
/// then assert the child ends with the guest's own exit code, the helper
/// wrote its run record to the session's destination, and the callback
/// received the synthetic `PeLoaded` row the launcher streams beside it
/// plus the helper's follow-up stream — `ConfigLoaded`, `ImportsResolved`
/// and the `ApiCall` rows — off the session's private dev socket.
#[test]
fn an_embedded_x86_session_keeps_the_helper_runtime_and_bridges_its_events() {
    // The x64 lane above pins the launcher's own loader stream; this one
    // routes the guest to the helper runtime.
    if fixture_arch() != "x86" {
        return;
    }
    if x86_helper().is_none() {
        panic!(
            "the x86 embedded-session lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-x86-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("override_provider");
    let provider = override_provider_library();

    // The plain callback lane, an x86 guest: no `RINE_DEV_SOCKET` in the
    // child's environment, so the session owns the helper's socket.
    let record = lane.join("run.json");
    let events_file = lane.join("events.jsonl");
    let child = spawn_embed_child(&guest, &provider, &record, &events_file, &home, None);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the dispatch through the helper keeps the guest's exit code, stderr:\n{stderr}"
    );

    let events = read_events(&events_file);
    assert!(
        !events.is_empty(),
        "the callback received the run's dev events, stderr:\n{stderr}"
    );

    // The synthetic lifecycle row the launcher streams into the callback
    // before dispatching, naming the guest the helper will run.
    assert!(
        events.iter().any(|event| matches!(
            event,
            DevEvent::PeLoaded { exe_path, architecture, .. }
                if exe_path == &guest.to_string_lossy().into_owned()
                    && architecture.contains("rine32 dispatch")
        )),
        "the callback received the synthetic PeLoaded row, stderr:\n{stderr}"
    );

    // The helper's follow-up stream rode the session's private dev socket
    // into the callback: the rows its own loader run streams.
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DevEvent::ConfigLoaded { .. })),
        "the callback received the helper's ConfigLoaded row, stderr:\n{stderr}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DevEvent::ImportsResolved { .. })),
        "the callback received the helper's ImportsResolved row, stderr:\n{stderr}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            DevEvent::ApiCall { dll, name, .. }
                if dll == "kernel32.dll" && name == "GetVersion"
        )),
        "the callback received the helper's ApiCall rows, stderr:\n{stderr}"
    );

    // The run record: the helper runtime wrote it where the session's
    // destination pointed, naming the guest the session ran and the
    // machine the helper executed.
    let landed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record).expect("the record landed"))
            .expect("the record is JSON");
    assert_eq!(
        landed["schema"], SCHEMA_TAG,
        "the record carries its schema tag"
    );
    assert_eq!(
        landed["guest"]["path"],
        guest.to_string_lossy().as_ref(),
        "the record names the guest the session ran"
    );
    assert_eq!(
        landed["guest"]["machine"], "i386",
        "the helper stamped the record of the run it served"
    );

    // A second embedded x86 session, this guest leaving by its own exit
    // code: the session ends the process with the code the guest left,
    // and the helper still writes its record to the session's place.
    let exit_guest = fixture_path("exit_code");
    let exit_record = lane.join("exit-run.json");
    let exit_events_file = lane.join("exit-events.jsonl");
    let exit_child = spawn_embed_child(
        &exit_guest,
        &provider,
        &exit_record,
        &exit_events_file,
        &home,
        None,
    );
    let exit_stderr = String::from_utf8_lossy(&exit_child.stderr).into_owned();
    assert_eq!(
        exit_child.status.code(),
        Some(42),
        "the embedded x86 run ends with the guest's own exit code, stderr:\n{exit_stderr}"
    );
    let exit_landed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&exit_record).expect("the record landed"))
            .expect("the record is JSON");
    assert_eq!(
        exit_landed["guest"]["path"],
        exit_guest.to_string_lossy().as_ref(),
        "the helper wrote the second run's record to the session's destination"
    );
    let exit_events = read_events(&exit_events_file);
    assert!(
        exit_events
            .iter()
            .any(|event| matches!(event, DevEvent::ImportsResolved { .. })),
        "the second run's callback received the helper's stream too, stderr:\n{exit_stderr}"
    );

    // Both sinks at once: the dashboard socket beside the callback. The
    // session still hands its private socket to the helper, and one
    // fan-out feeds each event the helper streams to both sinks — the
    // dashboard never sees a follow-up connection, only the rows the
    // session relays on its own parent connection.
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
        "the both-sinks x86 run's exit code is the guest's, stderr:\n{both_stderr}"
    );
    let socket_events = receiver
        .join()
        .expect("the receiver thread's socket events");
    let helper_rows_arrived = |events: &[DevEvent]| {
        events
            .iter()
            .any(|event| matches!(event, DevEvent::ConfigLoaded { .. }))
            && events
                .iter()
                .any(|event| matches!(event, DevEvent::ImportsResolved { .. }))
    };
    assert!(
        helper_rows_arrived(&socket_events),
        "the dashboard socket received the rows relayed from the helper, stderr:\n{both_stderr}"
    );
    let callback_events = read_events(&both_events_file);
    assert!(
        helper_rows_arrived(&callback_events),
        "the callback kept its stream with the socket beside it, stderr:\n{both_stderr}"
    );
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #68 (roadmap R7d): the session's injected entries and host
// allowlist answer the guest's environment APIs.
// ─────────────────────────────────────────────────────────────────────────

/// The child test's name for the environment-control re-exec lane.
const ENV_CHILD_TEST: &str = "embedded_env_control_child_run";

/// The child side: one embedded session whose guest reads its own
/// environment through the kernel32 environment implementations, with the
/// session's injected entry and host allowlist spelled as inputs, and the
/// config section's override spelled as data. When
/// `RINE_EMBED_ENV_CONTROL` is unset the session spells no environment
/// input at all, and the run keeps today's environment view.
#[test]
fn embedded_env_control_child_run() {
    // The process environment: the run mutates it, so this serializes
    // beside every other in-process embed test.
    let _lane = SESSION_PROCESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let Some(guest) = std::env::var_os("RINE_EMBED_ENV_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record =
        std::env::var_os("RINE_EMBED_ENV_RECORD").expect("the parent names the record's place");

    // The config section's override arrives as data, the way any driver
    // hands it, and lands before the exec seam the same way the CLI's
    // `[environment]` section does.
    let mut config = AppConfig::default();
    config
        .environment
        .insert("RINE_CONFIG_OVERRIDE".to_owned(), "from-config".to_owned());

    let session = GuestSession::new(guest)
        .with_config(config)
        .with_run_record_destination(Destination::File(PathBuf::from(record)));
    let session = if std::env::var_os("RINE_EMBED_ENV_CONTROL").is_some() {
        session
            .with_injected_env("RINE_GUEST_INJECTED", "from-session")
            .with_host_env_allowlist(["RINE_HOST_ALLOWED".to_owned()])
    } else {
        session
    };

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One embedded environment-control session per re-exec: the child is this
/// same test binary, asked for the environment child by name. The launcher's
/// own host variables ride the child's environment — the allowlisted one and
/// the allowlisted-out one alike — so the guest's answer is what the lane
/// reads, never the launcher's.
fn spawn_env_child(
    guest: &Path,
    record: &Path,
    home: &Path,
    controlled: bool,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(ENV_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_ENV_GUEST", guest)
        .env("RINE_EMBED_ENV_RECORD", record)
        .env("RINE_HOST_ALLOWED", "visible-host")
        .env("RINE_HOST_HIDDEN", "secret-host")
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE")
        .env_remove("RINE_GUEST_INJECTED")
        .env_remove("RINE_CONFIG_OVERRIDE")
        .env_remove(environment_runtime::GUEST_ENV_INJECTED_ENV)
        .env_remove(environment_runtime::GUEST_ENV_HOST_ALLOWLIST_ENV);
    // An x86 guest inside an embedded session routes to the helper runtime,
    // and the test binary's directory holds no `rine32` beside it: name the
    // helper the way the integration harness names it.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    if controlled {
        child.env("RINE_EMBED_ENV_CONTROL", "1");
    } else {
        child.env_remove("RINE_EMBED_ENV_CONTROL");
    }
    child
        .output()
        .expect("re-exec the test binary for one environment session")
}

/// The parent side: one embedded session spelling its environment inputs,
/// then one spelling none. The launcher's environment keeps its host
/// variables and still resolves providers and loads the guest, so the exit
/// code stays the guest's, and what the guest reads through its own
/// environment APIs is the answer the lane pins.
#[test]
fn an_embedded_session_hands_its_guest_environment_entries_and_an_allowlist() {
    // The x86 leg routes through the helper runtime, which spells the config
    // section's environment names beside the session's; the lane fails with
    // the named diagnostic when the pre-req script never built it.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 environment-control lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-env-control-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("env_session_control");

    // The session spelling its environment inputs: the injected entry and
    // the config section's override reach the guest's environment APIs, the
    // allowlisted host variable crosses, and the allowlisted-out one hides.
    let control_record = lane.join("control-run.json");
    let control = spawn_env_child(&guest, &control_record, &home, true);
    let control_stdout = String::from_utf8_lossy(&control.stdout).into_owned();
    let control_stderr = String::from_utf8_lossy(&control.stderr).into_owned();
    assert_eq!(
        control.status.code(),
        Some(0),
        "the launcher kept the environment it needs to load the guest, stderr:\n{control_stderr}"
    );
    for line in [
        "injected_a: from-session",
        "injected_w: from-session",
        "config_override: from-config",
        "allowlisted_a: visible-host",
        "hidden_a: absent",
        "seed_os: Windows_NT",
        "block_injected: 1",
        "block_allowlisted: 1",
        "block_hidden: 0",
    ] {
        assert!(
            control_stdout.contains(line),
            "the session's environment control answers `{line}` for the guest, stdout:\n{control_stdout}"
        );
    }

    // The session spelling no environment control at all: the store's seeded
    // Windows variables still answer, the host variables the launcher keeps
    // hide from the guest, and the existing environment lanes pass. The
    // config section's override still lands before the exec seam: it is the
    // run's config, not a session input.
    let plain_record = lane.join("plain-run.json");
    let plain = spawn_env_child(&guest, &plain_record, &home, false);
    let plain_stdout = String::from_utf8_lossy(&plain.stdout).into_owned();
    let plain_stderr = String::from_utf8_lossy(&plain.stderr).into_owned();
    assert_eq!(
        plain.status.code(),
        Some(0),
        "a session with no environment control still loads the guest, stderr:\n{plain_stderr}"
    );
    for line in [
        "injected_a: absent",
        "injected_w: absent",
        "config_override: from-config",
        "allowlisted_a: absent",
        "hidden_a: absent",
        "seed_os: Windows_NT",
        "block_injected: 0",
        "block_allowlisted: 0",
        "block_hidden: 0",
    ] {
        assert!(
            plain_stdout.contains(line),
            "an uncontrolled session keeps today's environment view, stdout:\n{plain_stdout}"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #72 (roadmap R8a): the session-side state provider answers the
// region-map query in-process, from a driver thread, while the run is in
// flight.
// ─────────────────────────────────────────────────────────────────────────

/// The child test's name for the region-query re-exec lane.
const REGION_CHILD_TEST: &str = "embedded_region_query_child_run";

/// The child side: one embedded session whose guest keeps a heap region
/// and a virtual region live through a sleep, and whose driver thread
/// answers region-map queries from the session's state provider while the
/// run is in flight. The answers the driver thread took land in the lane's
/// JSON, where the parent reads them.
#[test]
fn embedded_region_query_child_run() {
    // Issue #90 (roadmap R10c): the provider's rows belong to the session
    // whose run folded them, so this state-query lane no longer pins the
    // process mutex. The re-exec child runs this session alone,
    // and its driver thread answers its own session's rows.
    let Some(guest) = std::env::var_os("RINE_EMBED_REGION_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record =
        std::env::var_os("RINE_EMBED_REGION_RECORD").expect("the parent names the record's place");
    let answers_file =
        std::env::var_os("RINE_EMBED_REGION_ANSWERS").expect("the parent names the answers lane");
    let answers_file = PathBuf::from(answers_file);

    // A typed config keeps the run hermetic (issue #50), and the dev sink
    // is what arms the global dev hook: its rows — the launcher's own
    // alloc/free traffic, or the x86 helper's rows as the session relays
    // them — fold into the run's state provider. The sink itself drops
    // rows: the region-map answers, not the event stream, pin this lane.
    let session = std::sync::Arc::new(
        GuestSession::new(guest)
            .with_config(AppConfig::default())
            .with_run_record_destination(Destination::File(PathBuf::from(record)))
            .with_dev_event_sink(|_event: DevEvent| {}),
    );

    // The driver thread: the region-map query is a typed method on the
    // session, callable while the run is in flight. Poll until the
    // fixture's two regions go live, then answer once more under a row
    // budget and hand both answers to the lane.
    let driver = std::thread::spawn({
        let session = session.clone();
        move || {
            let started = std::time::Instant::now();
            loop {
                let full = session.query_region_map(StateQuery::RegionMap {
                    max_rows: usize::MAX,
                });
                let live = full
                    .rows
                    .iter()
                    .any(|row| row.source == "VirtualAlloc" && row.size == 4096)
                    && full
                        .rows
                        .iter()
                        .any(|row| row.source == "HeapAlloc" && row.size == 64);
                if live || started.elapsed() > Duration::from_secs(30) {
                    let capped = session.query_region_map(StateQuery::RegionMap { max_rows: 1 });
                    let file =
                        std::fs::File::create(&answers_file).expect("the answers lane is writable");
                    serde_json::to_writer(
                        std::io::BufWriter::new(file),
                        &serde_json::json!({ "full": full, "capped": capped }),
                    )
                    .expect("the answers serialize");
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    });
    drop(driver);

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One embedded region-query session per re-exec: the child is this same
/// test binary, asked for the region child by name.
fn spawn_region_child(
    guest: &Path,
    record: &Path,
    answers_file: &Path,
    home: &Path,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(REGION_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_REGION_GUEST", guest)
        .env("RINE_EMBED_REGION_RECORD", record)
        .env("RINE_EMBED_REGION_ANSWERS", answers_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    // An x86 guest inside an embedded session routes to the helper
    // runtime, whose rows the session relays into its state provider.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    child
        .output()
        .expect("re-exec the test binary for one region-query session")
}

/// The parent side: an embedded session on the lane's arch, asked for the
/// region map by a driver thread while the run is in flight. The answer
/// names its format version, carries the guest's live regions as typed
/// rows, and caps at the row budget a second query declared. Guest memory
/// bytes never ride an answer.
#[test]
fn a_region_map_query_answers_the_live_region_rows_mid_run() {
    // The lane drives both arches: the x64 launcher folds its own
    // alloc/free traffic into the provider store, and an x86 session
    // relays the helper runtime's rows into the same store.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 region-query lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-region-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("region_query");
    let record = lane.join("region-run.json");
    let answers_file = lane.join("region-answers.json");

    let child = spawn_region_child(&guest, &record, &answers_file, &home);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the region-query run keeps the guest's exit code, stderr:\n{stderr}"
    );

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file)
            .expect("the driver thread answered the region-map query mid-run"),
    )
    .expect("the answers lane carries JSON");

    let full = &answers["full"];
    assert_eq!(
        full["format"], "rine-region-map-v1",
        "the answer names the region-map format version, stderr:\n{stderr}"
    );

    let rows = full["rows"].as_array().expect("the answer's rows");
    let row_for = |want: &str| rows.iter().find(|row| row["source"] == want);
    let virtual_alloc = row_for("VirtualAlloc")
        .expect("the guest's VirtualAlloc region answers while the run is in flight");
    assert_eq!(virtual_alloc["size"], 4096);
    let heap_alloc =
        row_for("HeapAlloc").expect("the guest's heap region answers while the run is in flight");
    assert_eq!(heap_alloc["size"], 64);

    // The manifest fields generalize into the answer (issue #76, roadmap
    // R8e): the provider process's pid beside the rows, and the total
    // bytes the rows carry.
    let total_bytes = full["total_bytes"]
        .as_u64()
        .expect("a total the answer names");
    let rows_sum: u64 = rows
        .iter()
        .map(|row| row["size"].as_u64().expect("a size each region row names"))
        .sum();
    assert_eq!(
        total_bytes, rows_sum,
        "the answer totals the bytes of its live rows, stderr:\n{stderr}"
    );
    assert!(
        full["pid"].as_u64().expect("a pid the answer names") > 0,
        "the answer names the pid of the process the rows live in, stderr:\n{stderr}"
    );

    // A row's fields are its typed state alone: no field carries guest
    // memory bytes. The list grows the record fields issue #78 (roadmap
    // R8g) added to the rows.
    let mut keys: Vec<&str> = rows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "address",
            "allocation_base",
            "protect",
            "region_type",
            "size",
            "source",
            "state"
        ]
    );

    // The cap: the row budget a query declares caps its answer's rows,
    // and the answer names the cap beside the rows it kept.
    let capped = &answers["capped"];
    assert_eq!(capped["cap"], 1, "the capped query named its budget");
    assert_eq!(
        capped["rows"].as_array().expect("the capped rows").len(),
        1,
        "the answer caps at the declared budget"
    );
    assert_eq!(
        capped["total_rows"], full["total_rows"],
        "a capped answer still names the rows before the cap"
    );
    assert_eq!(full["total_rows"].as_u64().unwrap(), rows.len() as u64);
    assert!(
        rows.len() >= 2,
        "the guest's regions join the store it mapped with"
    );
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #78 (roadmap R8g): the region rows carry the richer record the
// run's alloc/free traffic carried — the protection, state, type and
// allocation base the guest's own `VirtualQuery` answers for the region.
// ─────────────────────────────────────────────────────────────────────────

/// The child test's name for the record-carrying region-query re-exec lane.
const REGION_RECORD_CHILD_TEST: &str = "embedded_region_record_child_run";

/// The child side: one embedded session whose guest answers its own
/// `VirtualQuery` record for a VirtualAlloc'd region and keeps the region
/// live through a sleep, and whose driver thread answers region-map
/// queries from the session's state provider while the run is in flight,
/// polling until a row carries the record its traffic made. The answer
/// lands in the lane's JSON, where the parent reads it beside the numbers
/// the guest printed.
#[test]
fn embedded_region_record_child_run() {
    // Issue #90 (roadmap R10c): the provider's rows belong to the session
    // whose run folded them, so this state-query lane no longer pins the
    // process mutex. The re-exec child runs this session alone,
    // and its driver thread answers its own session's rows.
    let Some(guest) = std::env::var_os("RINE_EMBED_REGION_RECORD_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let answers_file = PathBuf::from(
        std::env::var_os("RINE_EMBED_REGION_RECORD_ANSWERS")
            .expect("the parent names the answers lane"),
    );
    let run_record = PathBuf::from(
        std::env::var_os("RINE_EMBED_REGION_RECORD_RECORD")
            .expect("the parent names the run record's place"),
    );

    // The dev sink arms the global dev hook, whose alloc traffic now
    // carries the region record the kernel32 image made beside the bytes
    // (issue #78, roadmap R8g).
    let session = std::sync::Arc::new(
        GuestSession::new(guest)
            .with_config(AppConfig::default())
            .with_run_record_destination(Destination::File(run_record))
            .with_dev_event_sink(|_event: DevEvent| {}),
    );

    // The driver thread: poll until the VirtualAlloc row answers with the
    // record the alloc traffic carried, then hand the answer to the lane.
    let driver = std::thread::spawn({
        let session = session.clone();
        move || {
            let started = std::time::Instant::now();
            loop {
                let answer = session.query_region_map(StateQuery::RegionMap {
                    max_rows: usize::MAX,
                });
                let record_live = answer.rows.iter().any(|row| {
                    row.source == "VirtualAlloc"
                        && row.size == 4096
                        && row.protect.is_some()
                        && row.state.is_some()
                        && row.region_type.is_some()
                        && row.allocation_base.is_some()
                });
                if record_live || started.elapsed() > Duration::from_secs(30) {
                    let file =
                        std::fs::File::create(&answers_file).expect("the answers lane is writable");
                    serde_json::to_writer(std::io::BufWriter::new(file), &answer)
                        .expect("the answer serializes");
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    });
    drop(driver);

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One record-carrying region-query session per re-exec: the child is this
/// same test binary, asked for the record child by name.
fn spawn_region_record_child(
    guest: &Path,
    record: &Path,
    answers_file: &Path,
    home: &Path,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(REGION_RECORD_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_REGION_RECORD_GUEST", guest)
        .env("RINE_EMBED_REGION_RECORD_RECORD", record)
        .env("RINE_EMBED_REGION_RECORD_ANSWERS", answers_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    // An x86 guest inside an embedded session routes to the helper
    // runtime, whose records ride the relayed rows into the session's
    // state provider.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    child
        .output()
        .expect("re-exec the test binary for one record-carrying region query")
}

/// The parent side: the guest prints the record its own `VirtualQuery`
/// answers for the region, and the driver thread's region-map answer must
/// carry the same protection, state and type — and the allocation base
/// the row names — so the answer and the guest agree on one record on
/// both arches (issue #78, roadmap R8g).
#[test]
fn a_region_map_answer_row_matches_the_guest_virtualquery_record() {
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 record-query lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-region-record-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("region_query_record");
    let record = lane.join("region-record-run.json");
    let answers_file = lane.join("region-record-answers.json");

    let child = spawn_region_record_child(&guest, &record, &answers_file, &home);
    let stdout = String::from_utf8_lossy(&child.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the record-query run keeps the guest's exit code, stderr:\n{stderr}"
    );
    assert!(
        stdout.contains("region_query_record: done"),
        "the guest ran to its own end, stdout:\n{stdout}"
    );

    // The numbers the guest's `VirtualQuery` answered for the region.
    let queried = |label: &str| -> u64 {
        let needle = format!("region_query_record {label}: ");
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(&needle))
            .unwrap_or_else(|| panic!("the guest printed its query's {label}, stdout:\n{stdout}"))
            .trim()
            .parse()
            .expect("the query's number for the record field")
    };
    let (protect, state, region_type) = (queried("protect"), queried("state"), queried("type"));

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file)
            .expect("the driver thread answered the region-map query mid-run"),
    )
    .expect("the answers lane carries JSON");
    assert_eq!(
        answers["format"], "rine-region-map-v1",
        "the answer names the region-map format version, stderr:\n{stderr}"
    );

    let rows = answers["rows"].as_array().expect("the answer's rows");
    let row = rows
        .iter()
        .find(|row| row["source"] == "VirtualAlloc" && row["size"] == 4096)
        .expect("the guest's VirtualAlloc region answers while the run is in flight");

    // The row answers the record the guest's own `VirtualQuery` answered
    // for the same region — the assertion the issue names.
    assert_eq!(
        row["protect"], protect,
        "the row answers the protection VirtualQuery did, stderr:\n{stderr}"
    );
    assert_eq!(
        row["state"], state,
        "the row answers the state VirtualQuery did, stderr:\n{stderr}"
    );
    assert_eq!(
        row["region_type"], region_type,
        "the row answers the type VirtualQuery did, stderr:\n{stderr}"
    );
    // The fixture itself asserted the allocation base and the region base
    // are one and the same; the row's own base pins the pair beside it.
    assert_eq!(
        row["allocation_base"], row["address"],
        "the row names the base the region was allocated at, stderr:\n{stderr}"
    );

    // Heap traffic names no region record: the fields stay empty there.
    let heap = rows
        .iter()
        .find(|row| row["source"] == "HeapAlloc")
        .expect("the guest's heap region answers too");
    assert_eq!(
        (
            &heap["protect"],
            &heap["state"],
            &heap["region_type"],
            &heap["allocation_base"]
        ),
        (
            &serde_json::Value::Null,
            &serde_json::Value::Null,
            &serde_json::Value::Null,
            &serde_json::Value::Null
        ),
        "a heap row names no region record, stderr:\n{stderr}"
    );
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #74 (roadmap R8c): the session's state provider answers the
// handle-table query in-process, from a driver thread, while the run is
// in flight: open handles as live rows, and a closed handle gone the
// moment the guest closes it.
// ─────────────────────────────────────────────────────────────────────────

/// The child test's name for the handle-query re-exec lane.
const HANDLE_CHILD_TEST: &str = "embedded_handle_query_child_run";

/// The child side: one embedded session whose guest keeps an event and a
/// mutex handle live across a sleep, closes the event, and whose driver
/// thread answers handle-table queries from the session's state provider
/// while the run is in flight. The answers the driver thread took land in
/// the lane's JSON, where the parent reads them.
#[test]
fn embedded_handle_query_child_run() {
    // Issue #90 (roadmap R10c): the provider's rows belong to the session
    // whose run folded them, so this state-query lane no longer pins the
    // process mutex. The re-exec child runs this session alone,
    // and its driver thread answers its own session's rows.
    let Some(guest) = std::env::var_os("RINE_EMBED_HANDLE_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record =
        std::env::var_os("RINE_EMBED_HANDLE_RECORD").expect("the parent names the record's place");
    let answers_file =
        std::env::var_os("RINE_EMBED_HANDLE_ANSWERS").expect("the parent names the answers lane");
    let answers_file = PathBuf::from(answers_file);

    // A typed config keeps the run hermetic (issue #50), and the dev sink
    // is what arms the global dev hook: its rows — the launcher's own
    // handle traffic, or the x86 helper's rows as the session relays them
    // — fold into the run's state provider. The sink itself drops rows:
    // the handle-table answers, not the event stream, pin this lane.
    let session = std::sync::Arc::new(
        GuestSession::new(guest)
            .with_config(AppConfig::default())
            .with_run_record_destination(Destination::File(PathBuf::from(record)))
            .with_dev_event_sink(|_event: DevEvent| {}),
    );

    // The driver thread: the handle-table query is a typed method on the
    // session, callable while the run is in flight. Poll until the
    // fixture's two handles answer as live rows, ask once more once the
    // event's close has dropped it, and hand every answer to the lane.
    let driver = std::thread::spawn({
        let session = session.clone();
        move || {
            let query = |session: &GuestSession, max_rows: usize| {
                session.query_handle_table(StateQuery::HandleTable { max_rows })
            };
            let started = std::time::Instant::now();
            let live = loop {
                let live = query(&session, usize::MAX);
                if live.rows.iter().any(|row| row.kind == "Event")
                    && live.rows.iter().any(|row| row.kind == "Mutex")
                {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the fixture's handles never answered as live rows"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let after_close = loop {
                let after = query(&session, usize::MAX);
                if !after.rows.iter().any(|row| row.kind == "Event") {
                    break after;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the fold never dropped the handle the fixture closed"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let capped = query(&session, 1);
            let file = std::fs::File::create(&answers_file).expect("the answers lane is writable");
            serde_json::to_writer(
                std::io::BufWriter::new(file),
                &serde_json::json!({ "live": live, "after_close": after_close, "capped": capped }),
            )
            .expect("the answers serialize");
        }
    });
    drop(driver);

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One embedded handle-query session per re-exec: the child is this same
/// test binary, asked for the handle child by name.
fn spawn_handle_child(
    guest: &Path,
    record: &Path,
    answers_file: &Path,
    home: &Path,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(HANDLE_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_HANDLE_GUEST", guest)
        .env("RINE_EMBED_HANDLE_RECORD", record)
        .env("RINE_EMBED_HANDLE_ANSWERS", answers_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    // An x86 guest inside an embedded session routes to the helper
    // runtime, whose rows the session relays into its state provider.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    child
        .output()
        .expect("re-exec the test binary for one handle-query session")
}

/// The parent side: an embedded session on the lane's arch, asked for the
/// handle table by a driver thread while the run is in flight. The answer
/// names its format version, enumerates every live handle with the kind
/// and detail the traffic spelled, and drops a closed handle the moment
/// the guest closes it — a query issued after the fixture's `CloseHandle`
/// answers without the handle, while the still-open one answers on.
#[test]
fn a_handle_table_query_answers_the_live_handle_set_mid_run() {
    // The lane drives both arches: the x64 launcher folds its own handle
    // traffic into the provider store, and an x86 session relays the
    // helper runtime's rows into the same store.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 handle-query lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-handle-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("handle_query");
    let record = lane.join("handle-run.json");
    let answers_file = lane.join("handle-answers.json");

    let child = spawn_handle_child(&guest, &record, &answers_file, &home);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the handle-query run keeps the guest's exit code, stderr:\n{stderr}"
    );

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file)
            .expect("the driver thread answered the handle-table query mid-run"),
    )
    .expect("the answers lane carries JSON");

    let live = &answers["live"];
    assert_eq!(
        live["format"], "rine-handle-table-v1",
        "the answer names the handle-table format version, stderr:\n{stderr}"
    );

    let rows = live["rows"].as_array().expect("the answer's rows");
    let row_for = |want: &str| rows.iter().find(|row| row["kind"] == want);
    let event =
        row_for("Event").expect("the open event answers as a live row while the run is in flight");
    assert_eq!(
        event["detail"], "manual-reset",
        "the row carries the detail the handle traffic spelled"
    );
    let mutex = row_for("Mutex").expect("the open mutex answers as a live row too");
    assert_eq!(mutex["detail"], "(unnamed)");

    // A row's fields are its typed state alone: the handle, its kind, and
    // its detail. No field carries guest bytes.
    let mut keys: Vec<&str> = rows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(keys, ["detail", "handle", "kind"]);

    // The fold drops a handle the moment the guest closes it: the query
    // issued after the fixture's `CloseHandle` shows the handle gone,
    // while the handle the fixture kept open answers on.
    let after_close = &answers["after_close"];
    let after_rows = after_close["rows"].as_array().expect("the rows answer on");
    assert!(
        after_rows.iter().all(|row| row["kind"] != "Event"),
        "the closed event handle is gone from the answer the moment its close landed"
    );
    assert!(
        after_rows.iter().any(|row| row["kind"] == "Mutex"),
        "the mutex the guest did not close answers on"
    );
    assert_eq!(after_close["format"], "rine-handle-table-v1");

    // The cap: the row budget a query declares caps its answer's rows,
    // and the answer names the cap beside the rows it kept.
    let capped = &answers["capped"];
    assert_eq!(capped["cap"], 1, "the capped query named its budget");
    assert_eq!(
        capped["rows"].as_array().expect("the capped rows").len(),
        1,
        "the answer caps at the declared budget"
    );
    assert_eq!(
        capped["total_rows"], after_close["total_rows"],
        "a capped answer still names the rows before the cap"
    );
}

/// The child test's name for the threads-and-children re-exec lane.
const STATE_CHILD_TEST: &str = "embedded_state_query_child_run";

/// The child side: one embedded session whose guest makes a worker thread
/// and a child process, and whose driver thread answers the threads and
/// children queries from the session's state provider while the run is in
/// flight. The answers the driver thread took — beside the `ApiCall` rows'
/// thread ids, which the run's event sink collected — land in the lane's
/// JSON, where the parent reads them.
#[test]
fn embedded_state_query_child_run() {
    // Issue #90 (roadmap R10c): the provider's rows belong to the session
    // whose run folded them, so this state-query lane no longer pins the
    // process mutex. The re-exec child runs this session alone,
    // and its driver thread answers its own session's rows.
    let Some(guest) = std::env::var_os("RINE_EMBED_STATE_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record =
        std::env::var_os("RINE_EMBED_STATE_RECORD").expect("the parent names the record's place");
    let answers_file =
        std::env::var_os("RINE_EMBED_STATE_ANSWERS").expect("the parent names the answers lane");
    let answers_file = PathBuf::from(answers_file);
    let child_exe =
        std::env::var_os("RINE_EMBED_STATE_CHILD").expect("the parent names the guest's child exe");

    // A typed config keeps the run hermetic (issue #50), and its injected
    // environment names the fixture's child exe: the guest env store hides
    // host names unless a session injects them (issue #68). The dev sink
    // arms the global dev hook and collects the thread ids the `ApiCall`
    // rows stamp; the provider answers, not the event stream, pin the lane.
    let config = AppConfig {
        environment: std::collections::HashMap::from([(
            "RINE_STATE_CHILD".to_owned(),
            child_exe.into_string().expect("a plain child path"),
        )]),
        ..AppConfig::default()
    };
    let api_ids: std::sync::Arc<Mutex<Vec<u32>>> = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let api_ids = api_ids.clone();
        move |event: DevEvent| {
            if let DevEvent::ApiCall { thread_id, .. } = event {
                api_ids.lock().unwrap().push(thread_id);
            }
        }
    };
    let session = std::sync::Arc::new(
        GuestSession::new(guest)
            .with_config(config)
            .with_run_record_destination(Destination::File(PathBuf::from(record)))
            .with_dev_event_sink(sink),
    );

    // The driver thread: the threads and children queries are typed
    // methods on the session, callable while the run is in flight. Poll
    // for each state transition the fixture drives, and hand every answer
    // — beside the run's stamped thread ids — to the lane.
    let driver = std::thread::spawn({
        let session = session.clone();
        let api_ids = api_ids.clone();
        move || {
            let started = std::time::Instant::now();
            let live_threads = loop {
                let live = session.query_threads(StateQuery::Threads {
                    max_rows: usize::MAX,
                });
                if live.rows.iter().any(|row| row.handle != -2) {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the run's worker thread never answered as a row"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let live_children = loop {
                let live = session.query_children(StateQuery::Children {
                    max_rows: usize::MAX,
                });
                if !live.rows.is_empty() {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the child handles never answered as live rows"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let child_exit = loop {
                let reaped = session.query_children(StateQuery::Children {
                    max_rows: usize::MAX,
                });
                if !reaped.rows.is_empty() && reaped.rows.iter().all(|row| row.exit_code.is_some())
                {
                    break reaped;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the reaped child's exit code never landed on its rows"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let thread_exit = loop {
                let exited = session.query_threads(StateQuery::Threads {
                    max_rows: usize::MAX,
                });
                if exited
                    .rows
                    .iter()
                    .any(|row| row.handle != -2 && row.exit_code.is_some())
                {
                    break exited;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the worker thread's exit code never landed on its row"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let after_close_children = loop {
                let after = session.query_children(StateQuery::Children {
                    max_rows: usize::MAX,
                });
                if after.rows.is_empty() {
                    break after;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the closed child handles never dropped from the answer"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let after_close_threads = session.query_threads(StateQuery::Threads {
                max_rows: usize::MAX,
            });
            let capped = session.query_threads(StateQuery::Threads { max_rows: 1 });
            let stamped = api_ids.lock().unwrap().clone();
            let file = std::fs::File::create(&answers_file).expect("the answers lane is writable");
            serde_json::to_writer(
                std::io::BufWriter::new(file),
                &serde_json::json!({
                    "live_threads": live_threads,
                    "live_children": live_children,
                    "child_exit": child_exit,
                    "thread_exit": thread_exit,
                    "after_close_children": after_close_children,
                    "after_close_threads": after_close_threads,
                    "capped": capped,
                    "api_ids": stamped,
                }),
            )
            .expect("the answers serialize");
        }
    });
    drop(driver);

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// The state lane's child: this same test binary, asked for the state
/// child by name.
fn spawn_state_child(
    guest: &Path,
    child_exe: &Path,
    record: &Path,
    answers_file: &Path,
    home: &Path,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(STATE_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_STATE_GUEST", guest)
        .env("RINE_EMBED_STATE_RECORD", record)
        .env("RINE_EMBED_STATE_ANSWERS", answers_file)
        .env("RINE_EMBED_STATE_CHILD", child_exe)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    // An x86 guest inside an embedded session routes to the helper
    // runtime, whose rows the session relays into its state provider.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    child
        .output()
        .expect("re-exec the test binary for one state-query session")
}

/// The parent side: an embedded session on the lane's arch, asked for the
/// threads and the children by a driver thread while the run is in
/// flight. The threads answer enumerates the worker beside the ids the
/// run's `ApiCall` rows stamp; the children answer enumerates the child's
/// host pid and both handles mid-run, stamps the exit code once the child
/// has one, and drops the rows the moment the guest closes the handles —
/// while the thread rows answer on.
#[test]
fn threads_and_children_answer_the_run_state_mid_run() {
    // The lane drives both arches: the x64 launcher folds its own thread
    // and CreateProcess traffic into the provider store, and an x86
    // session relays the helper runtime's rows into the same store.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 state-query lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-state-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("state_query");
    let child_exe = fixture_path("exit_code");
    let record = lane.join("state-run.json");
    let answers_file = lane.join("state-answers.json");

    let child = spawn_state_child(&guest, &child_exe, &record, &answers_file, &home);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&child.stdout).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the state-query run keeps the guest's exit code, stderr:\n{stderr}"
    );
    for line in [
        "state_query: thread and child live",
        "state_query: thread joined",
        "state_query: child handles closed",
        "state_query: done",
    ] {
        assert!(
            stdout.contains(line),
            "the state-query run printed {line} on stdout, stdout:\n{stdout}"
        );
    }

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file)
            .expect("the driver thread answered the threads and children queries mid-run"),
    )
    .expect("the answers lane carries JSON");

    // The threads answer mid-run: the worker row, with the id the run's
    // ApiCall rows stamp beside their rows.
    let live_threads = &answers["live_threads"];
    assert_eq!(
        live_threads["format"], "rine-threads-v1",
        "the answer names the threads format version, stderr:\n{stderr}"
    );
    let rows = live_threads["rows"].as_array().expect("the answer's rows");
    let worker = rows
        .iter()
        .find(|row| row["handle"] != serde_json::json!(-2))
        .expect("the worker thread answers with its handle while the run is in flight");
    assert_ne!(
        worker["entry_point"], 0,
        "the thread traffic named the worker's entry point"
    );
    let mut keys: Vec<&str> = rows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(keys, ["entry_point", "exit_code", "handle", "thread_id"]);
    let ids: Vec<u64> = rows
        .iter()
        .map(|row| row["thread_id"].as_u64().expect("a numeric thread id"))
        .collect();
    let worker_id = worker["thread_id"].as_u64().expect("a numeric id");
    assert_ne!(
        worker_id, ids[0],
        "the worker answers beside the run's main threads"
    );

    // The children answer mid-run: the host pid the handle traffic
    // spelled, and the two handles the run was handed.
    let live_children = &answers["live_children"];
    assert_eq!(
        live_children["format"], "rine-children-v1",
        "the answer names the children format version"
    );
    let crows = live_children["rows"].as_array().expect("the rows");
    assert_eq!(crows.len(), 2, "both child handles answer as live rows");
    let pid = crows[0]["pid"]
        .as_u64()
        .expect("the host pid the detail spelled");
    assert_ne!(pid, 0, "the child row names a real host pid");
    assert!(
        crows.iter().all(|row| row["pid"] == serde_json::json!(pid)),
        "both child rows name the same host pid"
    );
    let mut ckeys: Vec<&str> = crows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    ckeys.sort();
    assert_eq!(ckeys, ["exit_code", "handle", "pid"]);

    // The reaped child: the exit code `reap_child` streamed lands on the
    // child rows while the handles still answer. Inside an embedded
    // session the kernel32 image spawns children through `current_exe`,
    // the test binary, so the exit code is the spawn's whatever it exits
    // with — the stamping is what's pinned here; the fixture child's own
    // exit code 42 is pinned in the dev-socket lane, where the child is
    // spawned under the rine binary itself.
    let child_exit = &answers["child_exit"];
    let child_exit_rows = child_exit["rows"].as_array().expect("the reaped rows");
    assert!(
        !child_exit_rows.is_empty(),
        "the reaped answer carried the child's live rows"
    );
    assert!(
        child_exit_rows
            .iter()
            .all(|row| row["exit_code"] != serde_json::Value::Null),
        "the reaped child's exit code landed on its rows: {child_exit_rows:?}"
    );

    // The exited worker keeps its row, exit code stamped.
    assert!(
        answers["thread_exit"]["rows"]
            .as_array()
            .expect("the exited rows")
            .iter()
            .any(|row| row["handle"] != serde_json::json!(-2)
                && row["exit_code"].as_u64() == Some(43)),
        "the worker's exit code landed on its row and the row answers on"
    );

    // The closes drop the child rows, while the thread rows answer on.
    let after_close = &answers["after_close_children"];
    assert!(
        after_close["rows"]
            .as_array()
            .expect("the post-close rows")
            .is_empty(),
        "the closed child handles dropped their rows"
    );
    assert!(
        answers["after_close_threads"]["rows"]
            .as_array()
            .expect("the post-close thread rows")
            .iter()
            .any(|row| row["thread_id"] == serde_json::json!(worker_id)
                && row["exit_code"].as_u64() == Some(43)),
        "the worker's row keeps answering after the child handles closed"
    );

    // The cap: the row budget a query declares caps its answer's rows,
    // and the answer names the cap beside the rows it kept.
    let capped = &answers["capped"];
    assert_eq!(capped["cap"], 1, "the capped query named its budget");
    assert_eq!(
        capped["rows"].as_array().expect("the capped rows").len(),
        1,
        "the answer caps at the declared budget"
    );
    assert!(
        capped["total_rows"].as_u64().expect("the total") > 1,
        "a capped answer still names every row before the cap"
    );

    // The join the issue names: the threads answer enumerates the very
    // ids the run's ApiCall rows stamped — and the worker's Sleep on its
    // own id.
    let stamped: Vec<u64> = answers["api_ids"]
        .as_array()
        .expect("the run stamped ApiCall rows")
        .iter()
        .map(|id| id.as_u64().expect("a numeric thread id"))
        .collect();
    assert!(
        stamped.contains(&worker_id),
        "an ApiCall row stamped the worker's id beside the threads answer's row for it"
    );
    assert!(
        stamped.iter().all(|id| ids.contains(id)),
        "every stamped ApiCall id names a thread the answer enumerated"
    );
}

/// The child test's name for the TLS-query re-exec lane.
const TLS_CHILD_TEST: &str = "embedded_tls_query_child_run";

/// The child side: one embedded session whose guest allocates three TLS
/// slots and frees them in steps, and whose driver thread answers the
/// TLS slots and fake TEB/PEB queries from the session's state provider
/// while the run is in flight. The answers the driver thread took land in
/// the lane's JSON, where the parent reads them.
#[test]
fn embedded_tls_query_child_run() {
    // Issue #90 (roadmap R10c): the provider's rows belong to the session
    // whose run folded them, so this state-query lane no longer pins the
    // process mutex. The re-exec child runs this session alone,
    // and its driver thread answers its own session's rows.
    let Some(guest) = std::env::var_os("RINE_EMBED_TLS_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record =
        std::env::var_os("RINE_EMBED_TLS_RECORD").expect("the parent names the record's place");
    let answers_file =
        std::env::var_os("RINE_EMBED_TLS_ANSWERS").expect("the parent names the answers lane");
    let answers_file = PathBuf::from(answers_file);

    // A typed config keeps the run hermetic (issue #50), and the dev sink
    // is what arms the global dev hook: its rows — the launcher's own TLS
    // traffic, or the x86 helper's rows as the session relays them — fold
    // into the run's state provider. The sink itself drops rows: the TLS
    // slots answers, not the event stream, pin this lane.
    let session = std::sync::Arc::new(
        GuestSession::new(guest)
            .with_config(AppConfig::default())
            .with_run_record_destination(Destination::File(PathBuf::from(record)))
            .with_dev_event_sink(|_event: DevEvent| {}),
    );

    // The driver thread: the TLS slots and fake TEB/PEB queries are typed
    // methods on the session, callable while the run is in flight. Poll
    // until both of the fixture's live slots show up, then again after
    // the first free shrinks the answer, and write every answer out.
    let driver = std::thread::spawn({
        let session = session.clone();
        move || {
            let started = std::time::Instant::now();
            // Poll until the store shows both slots the fixture keeps
            // live. The row count alone cannot gate the loop: the three
            // allocs fold one by one, and a window of two rows can be a
            // half-allocated store, not the fixture's two-live window.
            let live = loop {
                let live = session.query_tls_slots(StateQuery::TlsSlots {
                    max_rows: usize::MAX,
                });
                let has = |index: u32| live.rows.iter().any(|row| row.index == index);
                if has(2) && has(3) {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the fixture's slots never showed up as live rows within 30 seconds"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let blocks = session.query_teb_peb(StateQuery::TebPeb {});
            let after = loop {
                let after = session.query_tls_slots(StateQuery::TlsSlots {
                    max_rows: usize::MAX,
                });
                if after.rows.len() == 1 {
                    break after;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the answer never shrank to one slot within 30 seconds of the first free"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let capped = session.query_tls_slots(StateQuery::TlsSlots { max_rows: 1 });
            let file = std::fs::File::create(&answers_file).expect("the answers lane is writable");
            serde_json::to_writer(
                std::io::BufWriter::new(file),
                &serde_json::json!({
                    "live": live,
                    "blocks": blocks,
                    "after": after,
                    "capped": capped,
                }),
            )
            .expect("the answers serialize");
        }
    });
    drop(driver);

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One embedded TLS-query session per re-exec: the child is this same test
/// binary, asked for the TLS child by name.
fn spawn_tls_child(
    guest: &Path,
    record: &Path,
    answers_file: &Path,
    home: &Path,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(TLS_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_TLS_GUEST", guest)
        .env("RINE_EMBED_TLS_RECORD", record)
        .env("RINE_EMBED_TLS_ANSWERS", answers_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    // An x86 guest inside an embedded session routes to the helper
    // runtime, whose TLS traffic the session relays into its state
    // provider — and whose threading layer records the guest's fake
    // blocks in the helper runtime's own store.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    child
        .output()
        .expect("could not re-exec the test binary for one TLS-query session")
}

/// The parent side: an embedded session on the lane's arch, asked for the
/// TLS slots and the fake TEB/PEB scalars by a driver thread while the
/// run is in flight. The TLS answer enumerates exactly the indices the
/// run's TlsAlloc traffic allocated and its TlsFree traffic has not
/// dropped, and the fake-block answer names the two scalars the run's
/// threading layer installed beside the block its self-pointer points at.
#[test]
fn tls_slots_and_fake_blocks_answer_the_run_state_mid_run() {
    // The lane drives both arches: the x64 launcher folds its own TLS
    // traffic into the provider store, and an x86 session relays the
    // helper runtime's rows into the same store.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 TLS-query lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-tls-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("tls_query");
    let record = lane.join("tls-run.json");
    let answers_file = lane.join("tls-answers.json");

    let child = spawn_tls_child(&guest, &record, &answers_file, &home);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&child.stdout).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the TLS-query run keeps the guest's exit code, stderr:\n{stderr}"
    );
    for line in [
        "tls_query: first slot freed",
        "tls_query: two slots live",
        "tls_query: second slot freed",
        "tls_query: done",
    ] {
        assert!(
            stdout.contains(line),
            "the TLS-query run printed {line} on stdout, stdout:\n{stdout}"
        );
    }

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file)
            .expect("the driver thread did not write the answers file"),
    )
    .expect("the answers lane carries JSON");

    // The live-slots answer mid-run: the two slots the fixture keeps
    // live through its first window answer as rows, and a row's fields
    // are its typed state alone: no field carries guest TLS bytes.
    let live = &answers["live"];
    assert_eq!(
        live["format"], "rine-tls-slots-v1",
        "the answer reports the TLS slots format version, stderr:\n{stderr}"
    );
    let rows = live["rows"].as_array().expect("the answer's rows");
    let index_of = |row: &serde_json::Value| row["index"].as_u64().expect("the row has no index");
    let indices: Vec<u64> = rows.iter().map(index_of).collect();
    assert!(
        indices.contains(&2) && indices.contains(&3),
        "the answer lists the slots the run allocated: {indices:?}"
    );
    let mut row_keys: Vec<&str> = rows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    row_keys.sort();
    assert_eq!(row_keys, ["index"]);

    // The fake-block answer: the scalars the run's threading layer
    // installed beside the block the thread block points at. The x64
    // launcher installs its guest's blocks into its own store; an x86
    // guest's blocks live in the helper runtime's store, so the session's
    // own answer carries the launcher's pair whole or not at all.
    let blocks = &answers["blocks"];
    assert_eq!(
        blocks["format"], "rine-teb-peb-v1",
        "the answer reports the fake TEB/PEB format version, stderr:\n{stderr}"
    );
    let pair = (blocks["teb"].as_u64(), blocks["peb"].as_u64());
    if fixture_arch() == "x64" {
        assert!(
            pair.0.is_some_and(|teb| teb != 0) && pair.1.is_some_and(|peb| peb != 0),
            "the launcher's store has the fake-block bases it installed: {blocks}"
        );
    } else {
        assert_eq!(
            pair.0.is_some(),
            pair.1.is_some(),
            "the answer carries an installed fake-block pair whole: {blocks}"
        );
    }

    // The first free lands on the answer the moment its traffic does:
    // the fixture's second free dropped the slot at index 2, and only
    // index 3 still answers (issue #112: the index space skips the
    // reserved slot 0, so the fixture's three allocations land 1, 2, 3).
    let after = &answers["after"];
    let after_rows = after["rows"]
        .as_array()
        .expect("the after-free rows are not an array");
    assert_eq!(
        after_rows.len(),
        1,
        "the answer kept exactly one slot after the fixture's first free: {after_rows:?}"
    );
    assert_eq!(
        after_rows[0]["index"].as_u64(),
        Some(3),
        "the freed slot is gone and the kept slot remains"
    );

    // The cap: the row budget a query declares caps its answer's rows,
    // and the answer names the cap beside the rows it kept.
    let capped = &answers["capped"];
    assert_eq!(capped["cap"], 1, "the capped query named its budget");
    assert_eq!(
        capped["rows"].as_array().expect("the capped rows").len(),
        1,
        "the answer caps at the declared budget"
    );
    assert_eq!(
        capped["total_rows"].as_u64().expect("the total"),
        after["total_rows"].as_u64().expect("the after-free total"),
        "a capped answer still names every live row before the cap"
    );
}

/// The child test's name for the windows/GDI-objects query re-exec lane.
const WINDOW_GDI_CHILD_TEST: &str = "window_gdi_query_child_run";

/// The child side: one embedded session whose guest creates a parent
/// window, a child window, and a memory device context that selects a
/// bitmap and a brush, and whose driver thread answers the windows and GDI
/// objects queries from the session's state provider while the run is in
/// flight. The answers the driver thread took land in the lane's JSON,
/// where the parent reads them.
#[test]
fn window_gdi_query_child_run() {
    // Issue #90 (roadmap R10c): the provider's rows belong to the session
    // whose run folded them, so this state-query lane no longer pins the
    // process mutex. The re-exec child runs this session alone,
    // and its driver thread answers its own session's rows.
    let Some(guest) = std::env::var_os("RINE_EMBED_WINDOW_GDI_GUEST") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let record = std::env::var_os("RINE_EMBED_WINDOW_GDI_RECORD")
        .expect("the parent names the record's place");
    let answers_file = std::env::var_os("RINE_EMBED_WINDOW_GDI_ANSWERS")
        .expect("the parent names the answers lane");
    let answers_file = PathBuf::from(answers_file);

    // A typed config keeps the run hermetic (issue #50), and the dev sink
    // is what arms the global dev hook: its rows — the launcher's own
    // window and GDI traffic, or the x86 helper's rows as the session
    // relays them — fold into the run's state provider. The sink itself
    // drops rows: the windows and GDI objects answers pin this lane.
    let session = std::sync::Arc::new(
        GuestSession::new(guest)
            .with_config(AppConfig::default())
            .with_run_record_destination(Destination::File(PathBuf::from(record)))
            .with_dev_event_sink(|_event: DevEvent| {}),
    );

    // The driver thread: the windows and GDI objects queries are typed
    // methods on the session, callable while the run is in flight. Poll
    // until the fixture's two windows and its selected objects show up,
    // then again after the child window's destroy shrinks the windows
    // answer, and write every answer out.
    let driver = std::thread::spawn({
        let session = session.clone();
        move || {
            let started = std::time::Instant::now();
            let named = |row: &&rine_channel::WindowRow| {
                row.class_name == "QueryWindowClass"
                    && (row.title == "Query Parent" || row.title == "Query Child")
            };
            // Poll until the store shows both windows the fixture keeps
            // live. The row count alone cannot gate the loop: the two
            // creates fold one by one, and a window of one row can be a
            // half-created store, not the fixture's one-window window.
            let windows = loop {
                let live = session.query_windows(StateQuery::Windows {
                    max_rows: usize::MAX,
                });
                if live.rows.iter().filter(|row| named(row)).count() == 2 {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the fixture's windows never showed up as live rows within 30 seconds"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            // Poll until the store shows the objects the fixture's device
            // context selected, each naming that context beside it.
            let objects = loop {
                let live = session.query_gdi_objects(StateQuery::GdiObjects {
                    max_rows: usize::MAX,
                });
                let selected = |kind: &str| {
                    live.rows
                        .iter()
                        .any(|row| row.kind == kind && row.selected_by.is_some())
                };
                if selected("GdiBitmap") && selected("GdiBrush") {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the fixture's selected objects never showed up as live rows within 30 seconds"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let after = loop {
                let live = session.query_windows(StateQuery::Windows {
                    max_rows: usize::MAX,
                });
                if !live
                    .rows
                    .iter()
                    .any(|row| row.class_name == "QueryWindowClass" && row.title == "Query Child")
                {
                    break live;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the answer never shrank to the parent window within 30 seconds of the destroy"
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let after_objects = session.query_gdi_objects(StateQuery::GdiObjects {
                max_rows: usize::MAX,
            });
            let capped = session.query_windows(StateQuery::Windows { max_rows: 1 });
            let capped_objects = session.query_gdi_objects(StateQuery::GdiObjects { max_rows: 1 });
            let file = std::fs::File::create(&answers_file).expect("the answers lane is writable");
            serde_json::to_writer(
                std::io::BufWriter::new(file),
                &serde_json::json!({
                    "windows": windows,
                    "objects": objects,
                    "after": after,
                    "after_objects": after_objects,
                    "capped": capped,
                    "capped_objects": capped_objects,
                }),
            )
            .expect("the answers serialize");
        }
    });
    drop(driver);

    let error = session.run().expect_err("the run diverges into the guest");
    panic!("the run returned before the guest's exit ended it: {error}");
}

/// One embedded windows/GDI-objects query session per re-exec: the child is
/// this same test binary, asked for the window/GDI child by name.
fn spawn_window_gdi_child(
    guest: &Path,
    record: &Path,
    answers_file: &Path,
    home: &Path,
) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(WINDOW_GDI_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_EMBED_WINDOW_GDI_GUEST", guest)
        .env("RINE_EMBED_WINDOW_GDI_RECORD", record)
        .env("RINE_EMBED_WINDOW_GDI_ANSWERS", answers_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE");
    // An x86 guest inside an embedded session routes to the helper
    // runtime, whose window and GDI traffic the session relays into its
    // state provider.
    if let Some(helper) = x86_helper() {
        child.env("RINE_RINE32_HELPER", helper);
    }
    child
        .output()
        .expect("could not re-exec the test binary for one window/GDI query session")
}

/// The parent side: an embedded session on the lane's arch, asked for the
/// live windows and the live GDI objects by a driver thread while the run
/// is in flight. The windows answer enumerates exactly the HWNDs the run's
/// window traffic created, with the class, title and parent link that
/// traffic spelled, and the GDI objects answer enumerates the objects its
/// GDI traffic created by kind beside the device context that selects
/// them.
#[test]
fn windows_and_gdi_objects_answer_the_run_state_mid_run() {
    // The lane drives both arches: the x64 launcher folds its own window
    // and GDI traffic into the provider store, and an x86 session relays
    // the helper runtime's rows into the same store.
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 window/GDI-query lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }

    let lane = unique_temp_dir("embed-window-gdi-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let guest = fixture_path("window_gdi_query");
    let record = lane.join("window-gdi-run.json");
    let answers_file = lane.join("window-gdi-answers.json");

    let child = spawn_window_gdi_child(&guest, &record, &answers_file, &home);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&child.stdout).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the window/GDI-query run keeps the guest's exit code, stderr:\n{stderr}"
    );
    for line in [
        "window_gdi_query: windows and objects live",
        "window_gdi_query: child window destroyed",
        "window_gdi_query: done",
    ] {
        assert!(
            stdout.contains(line),
            "the window/GDI-query run printed {line} on stdout, stdout:\n{stdout}"
        );
    }

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file)
            .expect("the driver thread did not write the answers file"),
    )
    .expect("the answers lane carries JSON");

    // The live-windows answer mid-run: the two windows the fixture keeps
    // live through its first window answer as rows, and a row's fields are
    // its typed state alone: no field carries guest window bytes.
    let windows = &answers["windows"];
    assert_eq!(
        windows["format"], "rine-windows-v1",
        "the answer reports the windows format version, stderr:\n{stderr}"
    );
    let rows = windows["rows"].as_array().expect("the answer's rows");
    let title_of = |row: &serde_json::Value| {
        row["title"]
            .as_str()
            .expect("the row names no title of its window")
            .to_owned()
    };
    let child_row = rows
        .iter()
        .find(|row| title_of(row) == "Query Child")
        .expect("the child window answers as a live row");
    assert_eq!(
        child_row["class_name"], "QueryWindowClass",
        "the row carries the class the window traffic spelled"
    );
    let parent_row = rows
        .iter()
        .find(|row| title_of(row) == "Query Parent")
        .expect("the parent window answers as a live row");
    assert_eq!(
        child_row["parent"], parent_row["hwnd"],
        "the child row names the window it was created under"
    );
    assert!(
        parent_row["parent"].is_null(),
        "the overlapped window answers no parent link"
    );
    let mut row_keys: Vec<&str> = rows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    row_keys.sort();
    assert_eq!(row_keys, ["class_name", "hwnd", "parent", "title"]);

    // The GDI objects answer: every object the fixture created, by kind,
    // beside the device context its `SelectObject` traffic named.
    let objects = &answers["objects"];
    assert_eq!(
        objects["format"], "rine-gdi-objects-v1",
        "the answer reports the GDI objects format version, stderr:\n{stderr}"
    );
    let object_rows = objects["rows"]
        .as_array()
        .expect("the objects answer's rows");
    let selecting_dc = object_rows
        .iter()
        .find(|row| row["kind"] == "GdiBrush")
        .expect("the fixture's brush answers as a live object row")["selected_by"]
        .as_u64()
        .expect("the brush row names the device context that selects it");
    let bitmap_row = object_rows
        .iter()
        .find(|row| row["kind"] == "GdiBitmap" && row["selected_by"].as_u64() == Some(selecting_dc))
        .expect("a bitmap the fixture's device context selected answers as a live row");
    assert_eq!(
        bitmap_row["selected_by"], selecting_dc,
        "the bitmap row names the selecting device context"
    );
    let mut object_keys: Vec<&str> = object_rows[0]
        .as_object()
        .expect("a row object")
        .keys()
        .map(String::as_str)
        .collect();
    object_keys.sort();
    assert_eq!(object_keys, ["handle", "kind", "selected_by"]);

    // The child window's destroy lands on the answer the moment its
    // traffic does: the fixture destroyed the child, and only the parent
    // still answers.
    let after = &answers["after"];
    let after_rows = after["rows"]
        .as_array()
        .expect("the after-destroy rows are not an array");
    let titles: Vec<String> = after_rows.iter().map(title_of).collect();
    assert!(
        titles.contains(&"Query Parent".to_owned()) && !titles.contains(&"Query Child".to_owned()),
        "the destroyed child window is gone and the parent remains: {titles:?}"
    );

    // The cap: the row budget a query declares caps its answer's rows, and
    // the answer names the cap beside the rows it kept.
    let capped = &answers["capped"];
    assert_eq!(capped["cap"], 1, "the capped query named its budget");
    assert_eq!(
        capped["rows"].as_array().expect("the capped rows").len(),
        1,
        "the answer caps at the declared budget"
    );
    assert_eq!(
        capped["total_rows"].as_u64().expect("the total"),
        after["total_rows"]
            .as_u64()
            .expect("the after-destroy total"),
        "a capped answer still names every live row before the cap"
    );
    let capped_objects = &answers["capped_objects"];
    assert_eq!(
        capped_objects["cap"], 1,
        "the capped GDI objects query named its budget"
    );
    assert_eq!(
        capped_objects["rows"]
            .as_array()
            .expect("the capped rows")
            .len(),
        1,
        "the objects answer caps at the declared budget"
    );
    assert_eq!(
        capped_objects["total_rows"].as_u64().expect("the total"),
        answers["after_objects"]["total_rows"]
            .as_u64()
            .expect("the live objects total"),
        "the capped GDI objects answer still names every live row before the cap"
    );
}

// ─────────────────────────────────────────────────────────────────────────
// Issue #87 (roadmap R10b): the session owns one state bundle per run, and
// the run's kernel handle space and TLS index space answer from it; the
// region, heap, module and version families ride the bundle too (issues
// #88–#91 extended this lane family by family).
// ─────────────────────────────────────────────────────────────────────────

/// The child test's name for the session-state-bundle re-exec lane.
const SESSION_STATE_CHILD_TEST: &str = "session_state_bundle_child_run";

/// The fake bases the lane names its region and module rows at: nothing
/// the guest or the loader maps, so no row of either run collides.
const STATE_LANE_REGION_BASE: usize = 0x2234_0000;
const STATE_LANE_FRESH_REGION_BASE: usize = 0x4433_0000;
const STATE_LANE_DIRTY_MODULE_BASE: usize = 0x0005_0000;
const STATE_LANE_FRESH_MODULE_BASE: usize = 0x0006_0000;

// The first handle the window manager's own space hands out (issue #91),
// kept beside the lane so the window rows' base is spelled in one place.
const STATE_LANE_WINDOW_BASE: usize = 0x10000;

/// The registry rows the lane's private store answers before any attempt
/// installs a bundle: a dirty row the run's re-seeded store must not
/// inherit, beside the path the version defaults answer from.
const LANE_REGISTRY_DIRTY_PATH: &str = "SOFTWARE\\RineLane";
const LANE_CURRENT_VERSION_PATH: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";

/// The clock epoch the lane's published config file names: 2000-01-01
/// 00:00:00Z, as the `[determinism]` knob spells it (Unix seconds) and
/// as the FILETIME seconds the clock answers rides since 1601
/// (issue #92).
const LANE_CLOCK_EPOCH_UNIX_SECONDS: u64 = 946_684_800;
const LANE_CLOCK_EPOCH_100NS_SECONDS: u64 = 11_644_473_600 + LANE_CLOCK_EPOCH_UNIX_SECONDS;

/// The lanes count the times the private `_onexit` marker and the private
/// math error handler fired: one answer each (issue #92).
static LANE_ONEXIT_FIRED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LANE_MATH_FIRED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The lane's `_onexit` marker: it fires only when a still-registered
/// chain drains, so the run's fresh chain must never fire it.
unsafe extern "C" fn lane_onexit_marker() -> i32 {
    LANE_ONEXIT_FIRED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    0
}

/// The lane's math error handler: it fires only when the hook slot still
/// carries it, so the run's fresh slot must never call it (issue #92).
unsafe extern "C" fn lane_math_handler(
    _exception: *mut rine_common_msvcrt::CrtMathException,
) -> i32 {
    LANE_MATH_FIRED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    1
}

/// Whether the wide environment block at `block` names `entry`: the
/// block scans as the double-null-terminated `NAME=value` list the
/// `GetEnvironmentStringsW` answer carries.
fn lane_env_block_contains(block: *const u16, entry: &str) -> bool {
    let mut cursor = block;
    unsafe {
        while *cursor != 0 {
            let mut len = 0usize;
            while *cursor.add(len) != 0 {
                len += 1;
            }
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(cursor, len));
            if name.split('=').next() == Some(entry) {
                return true;
            }
            cursor = cursor.add(len + 1);
        }
        false
    }
}

/// The child side: this image's copy of the runtime answers from its private
/// bundle before any session runs, a first attempt refuses the run at the
/// canonical-knob validation before installing anything, and the attempt
/// that follows answers fresh kernel handle values, TLS indices, region
/// rows, the default heap, module rows, the spoofed Windows version, window
/// manager rows, GDI object handles, and the environment store, registry
/// store, environment block, command-line cache, run clock and CRT tables
/// of issue #92 through the bundle the session installed. The answers the
/// child took land in the lane's JSON, where the parent reads them. After
/// the second attempt's bundle retires with its session, a third attempt
/// runs and answers a fresh bundle of its own (issue #93): the run-claim
/// guard is gone, so the attempt after an installed-and-retired one is not
/// refused.
#[test]
fn session_state_bundle_child_run() {
    // This lane mutates the process environment, as every in-process embed
    // test does, and serializes behind the module mutex.
    let _lane = SESSION_PROCESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let Some(answers_file) = std::env::var_os("RINE_SESSION_STATE_ANSWERS") else {
        // The harness ran this lane helper on its own: no parent asked for
        // a child run, so there is nothing to run.
        return;
    };
    let answers_file = PathBuf::from(answers_file);

    // This image keeps private kernel handle and TLS index spaces where no
    // session bundle is handed out (issue #87: today's process-static
    // behavior, kept for images the host never installs a run for). Dirty
    // them first, so the fresh spaces the session hands out cannot be
    // inherited by accident.
    // The default heap row first: in the private space it takes the
    // first id, where the run's own row takes the id after its fresh
    // handle — so the lane can name both values (issue #88).
    let dirty_heap = rine_common_kernel32::memory::default_heap();
    let dirty_handle =
        rine_types::handles::handle_table().insert(rine_types::handles::HandleEntry::File(41));
    let dirty_index =
        rine_types::session_state::tls_alloc().expect("the private index space hands one out");
    assert!(rine_types::session_state::tls_set_value(dirty_index, 9));
    // The same for the region table and the module table: private rows
    // first, so the fresh rows the session hands out cannot be inherited
    // by accident (issue #88).
    rine_common_kernel32::memory::map_image_region(STATE_LANE_REGION_BASE, 0x1000);
    assert_eq!(
        rine_common_kernel32::memory::virtual_query(STATE_LANE_REGION_BASE).region_type,
        rine_common_kernel32::memory::MEM_IMAGE,
        "the private region table answers its row"
    );
    rine_common_kernel32::process::module_table()
        .lock()
        .unwrap()
        .push(rine_common_kernel32::process::MappedModule {
            base: STATE_LANE_DIRTY_MODULE_BASE,
            size: 0,
            name: "dirty.dll".into(),
            reference_count: 1,
            plugin_backed: true,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
    assert_eq!(
        rine_common_kernel32::process::get_module_handle("dirty.dll"),
        STATE_LANE_DIRTY_MODULE_BASE,
        "the private module table answers its row"
    );
    // The same for the version family (issue #89): a private spoof first,
    // so the fresh spoof the session lands cannot be inherited by
    // accident.
    rine_types::os::set_version(rine_types::os::VersionInfo {
        major: 7,
        minor: 5,
        build: 31337,
        service_pack_major: 1,
        service_pack_minor: 2,
        csd_version: "private-spoof".into(),
    });
    assert_eq!(
        rine_types::os::get_version().csd_version,
        "private-spoof",
        "the private version cell answers its own row"
    );
    // The same for the window and GDI families (issue #91): private rows
    // first, so the fresh window manager, class registry and GDI table the
    // session hands out cannot be inherited by accident. Two rows in each,
    // where the fresh spaces restart at their bases, so a fresh answer
    // that merely continued the private counter would stand out.
    let dirty_window =
        rine_types::windows::window_manager().create_window(rine_types::windows::WindowState {
            hwnd: rine_types::windows::HWND::NULL,
            class_name: "Private".into(),
            title: "private lane window".into(),
            style: 0,
            ex_style: 0,
            rect: rine_types::windows::Rect::default(),
            client_rect: rine_types::windows::Rect::default(),
            parent: rine_types::windows::HWND::NULL,
            visible: false,
            enabled: false,
            wnd_proc: 0,
            user_data: 0,
            menu: None,
            system_menu: None,
        });
    let _ = rine_types::windows::window_manager().create_window(rine_types::windows::WindowState {
        hwnd: rine_types::windows::HWND::NULL,
        class_name: "Private".into(),
        title: "second private window".into(),
        style: 0,
        ex_style: 0,
        rect: rine_types::windows::Rect::default(),
        client_rect: rine_types::windows::Rect::default(),
        parent: rine_types::windows::HWND::NULL,
        visible: false,
        enabled: false,
        wnd_proc: 0,
        user_data: 0,
        menu: None,
        system_menu: None,
    });
    assert_eq!(
        rine_types::windows::window_manager()
            .get_window(dirty_window)
            .map(|state| state.title),
        Some("private lane window".into()),
        "the private window manager answers its own row"
    );
    rine_types::windows::window_class_registry().register(
        "PrivateLaneClass".into(),
        rine_types::windows::WindowClass {
            name: "PrivateLaneClass".into(),
            style: 0,
            wnd_proc: 0,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: None,
            icon_sm: 0,
        },
    );
    assert!(
        rine_types::windows::window_class_registry()
            .get("PrivateLaneClass")
            .is_some(),
        "the private class registry answers its own row"
    );
    let dirty_pens = {
        let mut state = rine_common_gdi32::host_gdi_state_cell().lock().unwrap();
        let pen = |state: &mut rine_common_gdi32::GdiState, color| {
            // SAFETY: the lane's own GDI table, fresh from its base.
            unsafe { rine_common_gdi32::ops::create_pen(state, 0, 0, color) }
        };
        (pen(&mut state, 0x0041_2233), pen(&mut state, 0x0042_2233))
    };
    assert_eq!(
        dirty_pens.1,
        rine_common_gdi32::GDI_HANDLE_BASE + 1,
        "the private GDI table answers its rows from the handle base"
    );
    // The same for the families issue #92 moved: the environment store,
    // the registry store, the cached environment block and command line,
    // the run clock, and the CRT tables answer from this image's private
    // bundle first. The private store's entry and registry row ride the
    // private cells, so the fresh answers the run lands cannot be
    // inherited by accident.
    environment_runtime::set_var("RINE_LANE_PRIVATE_ENV", Some("private value"));
    let private_env_block =
        unsafe { rine_common_kernel32::environment::get_environment_strings_w() };
    let private_cmd_line = rine_common_kernel32::process::cached_cmd_line();
    // The private clock answers the host wall clock until a published
    // config names an epoch (issue #52): the lane epoch lands the
    // difference in the installed bundle's clock, not this cell's.
    let mut private_stamp = rine_types::date_time::FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    unsafe {
        rine_common_kernel32::date_time::get_system_time_as_file_time(
            rine_types::date_time::LPFILETIME::from_raw(&raw mut private_stamp),
        )
    };
    assert!(
        private_stamp.as_u64() / 10_000_000 > LANE_CLOCK_EPOCH_100NS_SECONDS,
        "the private clock answers the host wall clock"
    );
    // A private registry row the re-seeded store must not inherit.
    let registry_private_row = {
        let store = registry_runtime::registry_store();
        let seeded = store.with_root_mut(rine_types::registry::HKEY_LOCAL_MACHINE, |root| {
            root.create_subkey(LANE_REGISTRY_DIRTY_PATH).set_value(
                "Dirty".into(),
                rine_types::registry::RegistryValue::String("private row".into()),
            );
        });
        let answered = store.with_root(rine_types::registry::HKEY_LOCAL_MACHINE, |root| {
            root.open_subkey(LANE_REGISTRY_DIRTY_PATH).is_some()
        });
        seeded.is_some() && answered == Some(true)
    };
    assert!(
        registry_private_row,
        "the private registry store answers its own row"
    );
    // The CRT tables stand in the private bundle too: the private
    // `_onexit` chain and math hook answer their own rows, and the
    // pointer-valued tables record the cell they build first.
    rine_common_msvcrt::onexit(lane_onexit_marker as *const () as usize);
    let private_iob = rine_common_msvcrt::fake_iob_32_ptr();
    let private_commode = rine_common_msvcrt::commode_ptr();
    let private_lc_codepage = rine_common_msvcrt::___lc_codepage_func();
    let private_lconv = rine_common_msvcrt::localeconv();
    let private_main_args = rine_common_msvcrt::cached_main_args();
    let private_allocations = rine_common_msvcrt::crt_allocations();
    rine_common_msvcrt::set_user_math_err(lane_math_handler as *const () as usize);
    let math_answered_before = {
        let mut exception = rine_common_msvcrt::CrtMathException {
            type_: 0,
            name: std::ptr::null(),
            arg1: 0.0,
            arg2: 0.0,
            retval: 0.0,
        };
        let answered = unsafe { rine_common_msvcrt::invoke_user_math_err(&mut exception) };
        answered && LANE_MATH_FIRED.load(std::sync::atomic::Ordering::SeqCst) == 1
    };
    assert!(
        math_answered_before,
        "the private math hook answers its own row"
    );

    let dir = std::env::temp_dir().join("embed-session");
    std::fs::create_dir_all(&dir).expect("a lane temp dir");
    let guest = dir.join("session_state_lane.exe");
    write_minimal_probe_pe64(&guest);

    // The first attempt: a malformed canonical knob refuses the run at
    // validation, before the attempt installs a bundle. SAFETY: the
    // mutex serializes every session test in this target, so no other
    // session test races the environment.
    unsafe {
        std::env::set_var(
            rine_types::canonical_env::ENV_CANONICAL_OS_BUILD,
            "not-a-build-number",
        )
    };
    let refused = GuestSession::new(&guest)
        .with_config(AppConfig::default())
        .with_run_record_destination(Destination::Stdout)
        .run()
        .expect_err("a malformed canonical knob refuses the run");
    assert!(
        matches!(refused, SessionError::CanonicalEnvironment(_)),
        "the malformed knob refuses the run with the named error, not {refused}"
    );
    let installed_by_refusal = rine_types::session_state::acquired_session_state().is_null();
    // The refused attempt installed no bundle: the private version cell
    // still answers its own spoof, untouched (issue #89).
    let private_spoof_intact = rine_types::os::get_version().csd_version == "private-spoof";
    // SAFETY: the mutex serializes every session test in this target.
    unsafe { std::env::remove_var(rine_types::canonical_env::ENV_CANONICAL_OS_BUILD) };

    // The second attempt installs its bundle, then returns before the
    // guest's entry: the minimal probe image never maps. Its config
    // spoofs Windows XP, so the bundle's own answer is the one the
    // second attempt's config landed (issue #89). The same config names
    // the run clock's `[determinism]` epoch (issue #52) and the
    // `[environment]` entry the run's environment store seeds (issue #68):
    // the session publishes the run's config file behind it, so the
    // bundle's clock and store answer those rows (issue #92, roadmap R10e).
    let mut config = AppConfig::default();
    config.windows_version = rine_types::config::WindowsVersion::WinXP;
    config.determinism.epoch = Some(LANE_CLOCK_EPOCH_UNIX_SECONDS);
    config
        .environment
        .insert("RINE_LANE_SESSION_ENV".into(), "session value".into());
    let session = GuestSession::new(&guest)
        .with_config(config)
        .with_run_record_destination(Destination::Stdout);
    let error = session
        .run()
        .expect_err("the probe image ends the run before entry");
    assert!(
        matches!(
            error,
            SessionError::Probe(_) | SessionError::Pe(_) | SessionError::Loader(_)
        ),
        "the refused first attempt installed nothing, so the second attempt runs \
         and fails at the probe image: {error}"
    );

    // The run answers its own spaces through the installed bundle: the
    // first handle id and the first TLS index, with no row of the private
    // spaces in the answer.
    let installed = !rine_types::session_state::acquired_session_state().is_null();
    // The session's config landed its XP spoof in the installed bundle
    // when its config ran (issue #89): the version APIs answer the second
    // attempt's own version and none of the private cell's spoof crossed
    // into it.
    let session_spoof = rine_types::os::get_version();
    let session_spoof_is_xp = session_spoof.major == 5
        && session_spoof.minor == 1
        && session_spoof.build == 2600
        && session_spoof.service_pack_major == 3
        && session_spoof.csd_version == "Service Pack 3";
    // The window manager, class registry and GDI table answer the same
    // way through the installed bundle: no row of the private spaces
    // rides the run, and the run's fresh rows restart at the tables' own
    // bases (issue #91).
    let stale_window_gone = rine_types::windows::window_manager()
        .get_window(dirty_window)
        .is_none();
    let fresh_window =
        rine_types::windows::window_manager().create_window(rine_types::windows::WindowState {
            hwnd: rine_types::windows::HWND::NULL,
            class_name: "Lane".into(),
            title: "fresh lane window".into(),
            style: 0,
            ex_style: 0,
            rect: rine_types::windows::Rect::default(),
            client_rect: rine_types::windows::Rect::default(),
            parent: rine_types::windows::HWND::NULL,
            visible: false,
            enabled: false,
            wnd_proc: 0,
            user_data: 0,
            menu: None,
            system_menu: None,
        });
    let fresh_window_is_base = fresh_window.as_raw() == STATE_LANE_WINDOW_BASE;
    let fresh_window_visible = rine_types::windows::window_manager()
        .get_window(fresh_window)
        .is_some();
    let stale_class_gone = rine_types::windows::window_class_registry()
        .get("PrivateLaneClass")
        .is_none();
    rine_types::windows::window_class_registry().register(
        "FreshLaneClass".into(),
        rine_types::windows::WindowClass {
            name: "FreshLaneClass".into(),
            style: 0,
            wnd_proc: 0,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: None,
            icon_sm: 0,
        },
    );
    let fresh_class_registered = rine_types::windows::window_class_registry()
        .get("FreshLaneClass")
        .is_some();
    let (fresh_pen, fresh_pen_visible, stale_pens_gone) = {
        let mut state = rine_common_gdi32::host_gdi_state_cell().lock().unwrap();
        // No private pen row may have crossed into the run's table. The
        // bundle's table is still empty at this probe, so deleting the
        // private pens — allocated at the handle base too — answers
        // false, whatever the run allocates beside them.
        // SAFETY: the lane's fresh GDI table, deleting nothing it owns.
        let gone = unsafe {
            rine_common_gdi32::ops::delete_object(&mut state, dirty_pens.0)
                == rine_types::errors::BOOL::FALSE
                && rine_common_gdi32::ops::delete_object(&mut state, dirty_pens.1)
                    == rine_types::errors::BOOL::FALSE
        };
        // SAFETY: the bundle's fresh GDI table, answering from the base.
        let fresh_pen =
            unsafe { rine_common_gdi32::ops::create_pen(&mut state, 0, 0, 0x0043_2233) };
        // A second row lands right behind it, and deleting it answers
        // true: the bundle's table holds its run's own rows.
        // SAFETY: the lane's fresh GDI table only.
        let fresh_visible = {
            let second =
                unsafe { rine_common_gdi32::ops::create_pen(&mut state, 0, 0, 0x0044_2233) };
            unsafe {
                rine_common_gdi32::ops::delete_object(&mut state, second)
                    == rine_types::errors::BOOL::TRUE
            }
        };
        (fresh_pen, fresh_visible, gone)
    };
    let fresh_pen_base = fresh_pen == rine_common_gdi32::GDI_HANDLE_BASE;
    // The row the private space holds answers nothing in the installed
    // table: the bundle inherits no private row, it only restarts its
    // counter at the same base. Probe before the bundle hands out its own
    // row at 0x1000, where the dirty handle's id would collide.
    let dirty_row_gone = rine_types::handles::handle_table()
        .get_fd(dirty_handle)
        .is_none();
    let fresh_handle =
        rine_types::handles::handle_table().insert(rine_types::handles::HandleEntry::File(43));
    let fresh_index = rine_types::session_state::tls_alloc();
    let fresh_value = rine_types::session_state::tls_get_value(dirty_index);

    // The region table, the default heap, and the module table answer the
    // same way through the installed bundle: no row of the private
    // tables rides the run, and the run's own rows land in the bundle
    // (issue #88).
    let dirty_region_gone = rine_common_kernel32::memory::virtual_query(STATE_LANE_REGION_BASE)
        .state
        == rine_common_kernel32::memory::MEM_FREE;
    rine_common_kernel32::memory::map_image_region(STATE_LANE_FRESH_REGION_BASE, 0x1000);
    let fresh_region_visible =
        rine_common_kernel32::memory::virtual_query(STATE_LANE_FRESH_REGION_BASE).region_type
            == rine_common_kernel32::memory::MEM_IMAGE;
    let fresh_heap = rine_common_kernel32::memory::default_heap();
    let dirty_module_gone = rine_common_kernel32::process::get_module_handle("dirty.dll") == 0;
    rine_common_kernel32::process::module_table()
        .lock()
        .unwrap()
        .push(rine_common_kernel32::process::MappedModule {
            base: STATE_LANE_FRESH_MODULE_BASE,
            size: 0,
            name: "fresh.dll".into(),
            reference_count: 1,
            plugin_backed: true,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
    let fresh_module_handle = rine_common_kernel32::process::get_module_handle("fresh.dll");

    // The environment store, registry store, environment block, command
    // line, run clock and CRT tables answer the same way through the
    // installed bundle (issue #92): the run seeds its own config entries
    // and version defaults, its leaked block and cache are fresh, its
    // clock answers the published epoch, and no row of the private
    // cells rides into the run's answers.
    //
    // The environment store: the private entry answers nothing in the
    // run's store, and the run's config entry landed.
    let env_private_gone = environment_runtime::get_var("RINE_LANE_PRIVATE_ENV").is_none();
    let env_session_landed =
        environment_runtime::get_var("RINE_LANE_SESSION_ENV").as_deref() == Some("session value");
    // The run's cached environment block is its own, and carries the
    // session's entry.
    let fresh_env_block = unsafe { rine_common_kernel32::environment::get_environment_strings_w() };
    let env_block_fresh = !fresh_env_block.is_null() && fresh_env_block != private_env_block;
    let env_block_session_entry = lane_env_block_contains(fresh_env_block, "RINE_LANE_SESSION_ENV");
    // The command-line cache is the run's own, too.
    let cmd_line_fresh = !std::ptr::eq(
        rine_common_kernel32::process::cached_cmd_line(),
        private_cmd_line,
    );
    // The registry store: no private row rides the run's store, which
    // answers the second attempt's config version defaults.
    let registry_private_gone = registry_runtime::registry_store()
        .with_root(rine_types::registry::HKEY_LOCAL_MACHINE, |root| {
            root.open_subkey(LANE_REGISTRY_DIRTY_PATH).is_none()
        })
        == Some(true);
    let registry_answers_xp = registry_runtime::registry_store().with_root(
        rine_types::registry::HKEY_LOCAL_MACHINE,
        |root| {
            root.open_subkey(LANE_CURRENT_VERSION_PATH)
                .and_then(|key| key.get_value("ProductName"))
                .map(|value| match value {
                    rine_types::registry::RegistryValue::String(name) => {
                        name == "Windows XP Professional"
                    }
                    _ => false,
                })
        },
    ) == Some(Some(true));
    // The run clock answers the published epoch, not the host wall
    // clock: its counter starts at the epoch and advances from there.
    let clock_answers_lane_epoch = {
        let mut stamp = rine_types::date_time::FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        unsafe {
            rine_common_kernel32::date_time::get_system_time_as_file_time(
                rine_types::date_time::LPFILETIME::from_raw(&raw mut stamp),
            )
        };
        stamp.as_u64() / 10_000_000 == LANE_CLOCK_EPOCH_100NS_SECONDS
    };
    // The CRT tables: no private pointer rides the run's tables, and the
    // run's `_onexit` chain and math hook slot start fresh.
    let iob_fresh = rine_common_msvcrt::fake_iob_32_ptr() != private_iob;
    let data_cells_fresh = rine_common_msvcrt::commode_ptr() != private_commode;
    let lc_codepage_fresh = rine_common_msvcrt::___lc_codepage_func() != private_lc_codepage;
    let lconv_fresh = rine_common_msvcrt::localeconv() != private_lconv;
    let args_fresh = !std::ptr::eq(rine_common_msvcrt::cached_main_args(), private_main_args);
    let allocations_fresh =
        !std::ptr::eq(rine_common_msvcrt::crt_allocations(), private_allocations);
    // The private chain's marker never fires into the run's drain.
    // SAFETY: the lane's own marker and handler, never registered in the
    // run's tables.
    unsafe {
        LANE_ONEXIT_FIRED.store(0, std::sync::atomic::Ordering::SeqCst);
        rine_common_msvcrt::_cexit();
    }
    let onexit_chain_fresh = LANE_ONEXIT_FIRED.load(std::sync::atomic::Ordering::SeqCst) == 0;
    let math_hook_fresh = {
        LANE_MATH_FIRED.store(0, std::sync::atomic::Ordering::SeqCst);
        let mut exception = rine_common_msvcrt::CrtMathException {
            type_: 0,
            name: std::ptr::null(),
            arg1: 0.0,
            arg2: 0.0,
            retval: 0.0,
        };
        let invoked = unsafe { rine_common_msvcrt::invoke_user_math_err(&mut exception) };
        !invoked && LANE_MATH_FIRED.load(std::sync::atomic::Ordering::SeqCst) == 0
    };

    // The session retiring clears its install slot: no image answers a
    // bundle behind a freed one.
    drop(session);
    let cleared = rine_types::session_state::acquired_session_state().is_null();
    // And with the bundle retired, the private cell answers its own spoof
    // again: the run's XP spoof never left the bundle (issue #89).
    let private_spoof_restored = rine_types::os::get_version().csd_version == "private-spoof";
    // The environment store and the CRT tables retire the same way: the
    // private answers own their cells again, and no row the run built in
    // the bundle crossed back (issue #92).
    let private_env_restored =
        environment_runtime::get_var("RINE_LANE_PRIVATE_ENV").as_deref() == Some("private value");
    let iob_restored = rine_common_msvcrt::fake_iob_32_ptr() == private_iob;
    // The window manager, class registry and GDI table retire the same
    // way: the private spaces answer their own rows again, their counters
    // continuing where the private rows left off — no row the run
    // allocated in the bundle crossed back, and no fresh space restarted
    // at the bases (issue #91).
    let private_window_continues = {
        let next =
            rine_types::windows::window_manager().create_window(rine_types::windows::WindowState {
                hwnd: rine_types::windows::HWND::NULL,
                class_name: "Private".into(),
                title: "third private window".into(),
                style: 0,
                ex_style: 0,
                rect: rine_types::windows::Rect::default(),
                client_rect: rine_types::windows::Rect::default(),
                parent: rine_types::windows::HWND::NULL,
                visible: false,
                enabled: false,
                wnd_proc: 0,
                user_data: 0,
                menu: None,
                system_menu: None,
            });
        next.as_raw()
    };
    let private_class_restored = rine_types::windows::window_class_registry()
        .get("PrivateLaneClass")
        .is_some()
        && rine_types::windows::window_class_registry()
            .get("FreshLaneClass")
            .is_none();
    let private_gdi_continues = {
        let mut state = rine_common_gdi32::host_gdi_state_cell().lock().unwrap();
        // SAFETY: the private GDI table, back answering from its own
        // counter.
        unsafe { rine_common_gdi32::ops::create_pen(&mut state, 0, 0, 0x0045_2233) }
    };

    // The retry after an attempt that installed its bundle and retired it
    // (issue #93): the run-claim guard is gone, so the process runs this
    // attempt too, and it installs a fresh bundle of its own. The fresh
    // state the retry answers: its handle space hands out its first id at
    // the base again, and its environment store seeds from its own
    // published config entry.
    let mut retry_config = AppConfig::default();
    retry_config
        .environment
        .insert("RINE_LANE_RETRY_ENV".into(), "retry value".into());
    let retry = GuestSession::new(&guest)
        .with_config(retry_config)
        .with_run_record_destination(Destination::Stdout);
    let error = retry
        .run()
        .expect_err("the probe image ends the retry before entry");
    assert!(
        matches!(
            error,
            SessionError::Probe(_) | SessionError::Pe(_) | SessionError::Loader(_)
        ),
        "the attempt after a retired bundle runs, not a refusal: {error}"
    );
    let retry_installed = !rine_types::session_state::acquired_session_state().is_null();
    let retry_handle_base = rine_types::handles::handle_table()
        .insert(rine_types::handles::HandleEntry::File(44))
        .as_raw();
    let retry_env_landed =
        environment_runtime::get_var("RINE_LANE_RETRY_ENV").as_deref() == Some("retry value");

    let answers = std::fs::File::create(&answers_file).expect("the answers lane is writable");
    // The R10b–R10d rows beside the R10e rows: one object per family
    // group, merged before the write, so the macro recursion stays in
    // its depth budget.
    let mut answers_json = serde_json::json!({
        "refused_before_install": installed_by_refusal,
        "private_spoof_intact": private_spoof_intact,
        "installed": installed,
        "session_spoof_is_xp": session_spoof_is_xp,
        "private_spoof_restored": private_spoof_restored,
        "fresh_handle_base": fresh_handle.as_raw(),
        "dirty_row_gone": dirty_row_gone,
        "fresh_index": fresh_index,
        "fresh_value": fresh_value,
        "cleared_on_drop": cleared,
        "dirty_region_gone": dirty_region_gone,
        "fresh_region_visible": fresh_region_visible,
        "dirty_heap_base": dirty_heap.as_raw(),
        "fresh_heap_base": fresh_heap.as_raw(),
        "dirty_module_gone": dirty_module_gone,
        "fresh_module_handle": fresh_module_handle,
        "stale_window_gone": stale_window_gone,
        "fresh_window_is_base": fresh_window_is_base,
        "fresh_window_visible": fresh_window_visible,
        "stale_class_gone": stale_class_gone,
        "fresh_class_registered": fresh_class_registered,
        "fresh_pen_base": fresh_pen_base,
        "fresh_pen_visible": fresh_pen_visible,
        "stale_pens_gone": stale_pens_gone,
        "private_window_continues": private_window_continues as u64,
        "private_class_restored": private_class_restored,
        "private_gdi_continues": private_gdi_continues as u64,
        "retry_installed": retry_installed,
        "retry_handle_base": retry_handle_base,
        "retry_env_landed": retry_env_landed,
    });
    let r10e_answers = serde_json::json!({
        "env_private_gone": env_private_gone,
        "env_session_landed": env_session_landed,
        "env_block_fresh": env_block_fresh,
        "env_block_session_entry": env_block_session_entry,
        "cmd_line_fresh": cmd_line_fresh,
        "registry_private_gone": registry_private_gone,
        "registry_answers_xp": registry_answers_xp,
        "clock_answers_lane_epoch": clock_answers_lane_epoch,
        "iob_fresh": iob_fresh,
        "data_cells_fresh": data_cells_fresh,
        "lc_codepage_fresh": lc_codepage_fresh,
        "lconv_fresh": lconv_fresh,
        "args_fresh": args_fresh,
        "allocations_fresh": allocations_fresh,
        "onexit_chain_fresh": onexit_chain_fresh,
        "math_answered_before": math_answered_before,
        "math_hook_fresh": math_hook_fresh,
        "private_env_restored": private_env_restored,
        "iob_restored": iob_restored,
    });
    let serde_json::Value::Object(r10e_answers) = r10e_answers else {
        panic!("the issue #92 answers are a json object");
    };
    answers_json
        .as_object_mut()
        .expect("a json object")
        .extend(r10e_answers);
    serde_json::to_writer(std::io::BufWriter::new(answers), &answers_json)
        .expect("the answers serialize");
}

/// One embedded session per re-exec for the state-bundle lane: the child is
/// this same test binary, asked for the state-bundle child by name.
fn spawn_session_state_child(answers_file: &Path, home: &Path) -> std::process::Output {
    let mut child = std::process::Command::new(
        std::env::current_exe().expect("the test binary re-execs itself"),
    );
    child
        .arg("--exact")
        .arg(SESSION_STATE_CHILD_TEST)
        .arg("--nocapture")
        .env("HOME", home)
        .env("RINE_PLUGIN_DIR", plugin_dir_for_arch())
        .env("RINE_SESSION_STATE_ANSWERS", answers_file)
        .env_remove("RINE_DEV_SOCKET")
        .env_remove("RINE_RUN_RECORD")
        .env_remove("RINE_STATE_DIR")
        .env_remove("RINE_CANONICAL_OS_BUILD")
        .env_remove("RINE_CANONICAL_LOCALE")
        .env_remove("RINE_CANONICAL_CODE_PAGE")
        .env_remove(environment_runtime::GUEST_ENV_INJECTED_ENV)
        .env_remove(environment_runtime::GUEST_ENV_HOST_ALLOWLIST_ENV)
        .env_remove(rine_types::filesystem::CONFIG_FILE_ENV);
    child
        .output()
        .expect("could not re-exec the test binary for one state-bundle session")
}

/// The parent side: a process whose private runtime statics are dirty sees a
/// first attempt that fails before installing a bundle, then a second
/// attempt that installs its bundle and answers fresh kernel handle values,
/// TLS indices, region rows, the default heap, module rows, the spoofed
/// Windows version, fresh window manager rows and GDI object handles, and
/// the environment store, hermetic registry store, environment block,
/// command line, run clock and CRT tables of issue #92 through the bundle
/// the session installed — the bundle rides the attempt, and the session
/// that owns it retires it (issue #87, issues #88–#91 for the earlier
/// family rows, and issue #92 for the environment, registry, clock and CRT
/// families). With every family inside the bundle, the run-claim guard is
/// gone (issue #93): a third attempt runs after the second installed and
/// retired its bundle, answering a fresh bundle of its own.
#[test]
fn a_second_attempt_in_one_process_answers_fresh_kernel_tls_windows_gdi_and_session_rows() {
    let lane = unique_temp_dir("embed-session-state-lane");
    let home = lane.join("home");
    std::fs::create_dir_all(&home).expect("a lane home");
    let answers_file = lane.join("session-state-answers.json");

    let child = spawn_session_state_child(&answers_file, &home);
    let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
    assert_eq!(
        child.status.code(),
        Some(0),
        "the state-bundle child run ends green, stderr:\n{stderr}"
    );

    let answers: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&answers_file).expect("the child did not write the answers file"),
    )
    .expect("the answers lane carries JSON");

    assert_eq!(
        answers["refused_before_install"], true,
        "the refused attempt installed no bundle, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["private_spoof_intact"], true,
        "the refused attempt left the private version cell's spoof untouched, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["installed"], true,
        "the second attempt's bundle rides the claim, stderr:\n{stderr}"
    );
    // The version family rode the bundle too (issue #89): the second
    // attempt's config lands its own spoof in the installed bundle at the
    // exec seam, and the private cell's spoof never crossed into it.
    assert_eq!(
        answers["session_spoof_is_xp"], true,
        "the installed bundle answers the second attempt's own config, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["private_spoof_restored"], true,
        "the run's spoof never left its bundle: the private cell answers its own row when the session retires, stderr:\n{stderr}"
    );
    // The fresh spaces hand out their first values: the kernel handle space
    // starts at the 0x1000 base, and the row the private spaces hold answers
    // nothing there.
    assert_eq!(
        answers["fresh_handle_base"].as_i64(),
        Some(0x1000),
        "the installed bundle hands out its own first handle id, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["dirty_row_gone"], true,
        "the installed bundle answers no row of the private spaces, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_index"].as_u64(),
        Some(1),
        "the installed bundle's TLS index space starts fresh, skipping the \
         reserved slot 0, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_value"].as_u64(),
        Some(0),
        "and carries no value the private spaces set, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["cleared_on_drop"], true,
        "the session retiring its bundle clears the install slot, stderr:\n{stderr}"
    );
    // The region table, the default heap, and the module table rode the
    // bundle too (issue #88): the private rows answer nothing in the
    // run's tables, and the run's own rows land in the bundle.
    assert_eq!(
        answers["dirty_region_gone"], true,
        "the installed bundle answers no private region row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_region_visible"], true,
        "the installed bundle answers its own region row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["dirty_heap_base"].as_i64(),
        Some(0x1000),
        "the private default heap keeps its own kernel handle space's id, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_heap_base"].as_i64(),
        Some(0x1001),
        "the run's default heap is a row of its own kernel handle space, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["dirty_module_gone"], true,
        "the installed bundle answers no private module row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_module_handle"].as_i64(),
        Some(0x0006_0000),
        "the installed bundle answers its own module row, stderr:\n{stderr}"
    );
    // The window manager, class registry and GDI/device-context table ride
    // the bundle the same way (issue #91): no private row rides the run,
    // the run's rows answer fresh from the tables' own bases, and the
    // private spaces answer their own counters again when the session
    // retires.
    assert_eq!(
        answers["stale_window_gone"], true,
        "the installed bundle answers no private window row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_window_is_base"], true,
        "the installed bundle's window manager restarts its handle space at the base, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_window_visible"], true,
        "the installed bundle answers its own window row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["stale_class_gone"], true,
        "the installed bundle's class registry answers no private class row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_class_registered"], true,
        "the installed bundle's class registry holds its run's own class row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_pen_base"], true,
        "the installed bundle's GDI table hands out its first handle at the base, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["fresh_pen_visible"], true,
        "the installed bundle's GDI table holds its run's own object row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["stale_pens_gone"], true,
        "the installed bundle's GDI table answers no private object row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["private_window_continues"].as_i64(),
        Some((STATE_LANE_WINDOW_BASE + 2) as i64),
        "the private window manager keeps its own counter across the run, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["private_class_restored"], true,
        "the private class registry answers its own row again when the session retires, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["private_gdi_continues"].as_i64(),
        Some((rine_common_gdi32::GDI_HANDLE_BASE + 2) as i64),
        "the private GDI table keeps its own counter across the run, stderr:\n{stderr}"
    );
    // The environment store, registry store, environment block, command
    // line, run clock and CRT tables rode the bundle the same way
    // (issue #92): the run seeds its own config entries and version
    // defaults, builds its own leaked block and command-line cache,
    // answers the published clock epoch, and never inherits a row of the
    // private cells.
    assert_eq!(
        answers["env_private_gone"], true,
        "the installed bundle answers no private environment entry, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["env_session_landed"], true,
        "the installed bundle answers the run's own config environment, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["env_block_fresh"], true,
        "the installed bundle builds its own environment block, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["env_block_session_entry"], true,
        "the run's environment block carries its own config entry, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["cmd_line_fresh"], true,
        "the installed bundle caches its own command line, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["registry_private_gone"], true,
        "the installed bundle answers no private registry row, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["registry_answers_xp"], true,
        "the installed bundle's registry answers the run's own config version, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["clock_answers_lane_epoch"], true,
        "the installed bundle's clock answers the published epoch, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["iob_fresh"], true,
        "the installed bundle builds its own fake iob tables, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["data_cells_fresh"], true,
        "the installed bundle leaks its own CRT data cells, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["lc_codepage_fresh"], true,
        "the installed bundle owns its own code-page cell, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["lconv_fresh"], true,
        "the installed bundle builds its own lconv table, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["args_fresh"], true,
        "the installed bundle builds its own main args arrays, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["allocations_fresh"], true,
        "the installed bundle tracks only its own allocations, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["onexit_chain_fresh"], true,
        "the installed bundle drains its own empty _onexit chain, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["math_answered_before"], true,
        "the private math hook answered its own row before the run, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["math_hook_fresh"], true,
        "the installed bundle's math hook slot starts with no handler, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["private_env_restored"], true,
        "the private environment store answers its own entry again when the session retires, stderr:\n{stderr}",
    );
    assert_eq!(
        answers["iob_restored"], true,
        "the private fake iob tables answer their own rows again when the session retires, stderr:\n{stderr}",
    );
    // The retry after an attempt that installed its bundle and retired it
    // (issue #93, roadmap R10): the run-claim guard is gone, so the third
    // attempt in one process runs and answers a fresh bundle of its own.
    assert_eq!(
        answers["retry_installed"], true,
        "the attempt after a retired bundle installs its own bundle, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["retry_handle_base"].as_i64(),
        Some(0x1000),
        "the retry's handle space hands out its first id at the base, stderr:\n{stderr}"
    );
    assert_eq!(
        answers["retry_env_landed"], true,
        "the retry's fresh bundle answers its own config entry, stderr:\n{stderr}"
    );
    // The hermetic-runs contract of issue #50: the second attempt's config
    // arrived as input, so it persisted nothing under its state tree either
    // (the state root hangs off the child's `HOME`, the lane home).
    assert_no_state_written(&home);
}
