use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rine_channel::DevEvent;

pub const DEFAULT_FIXTURE_ARCH: &str = "x64";

pub fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("could not find workspace root")
        .to_path_buf()
}

pub fn fixture(name: &str) -> PathBuf {
    let arch = fixture_arch();
    if let Some(exe) = try_fixture(name) {
        return exe;
    }

    let candidate = fixture_path_for_arch(name, arch);
    panic!(
        "fixture not found for arch `{arch}`: {}\nRun `tests/build_fixtures.sh` to build fixtures.",
        candidate.display()
    );
}

pub fn try_fixture(name: &str) -> Option<PathBuf> {
    let arch = fixture_arch();
    let candidate = fixture_path_for_arch(name, arch);
    candidate.exists().then_some(candidate)
}

pub fn fixture_arch() -> &'static str {
    match std::env::var("RINE_FIXTURE_ARCH") {
        Ok(value) if value.eq_ignore_ascii_case("x86") => "x86",
        Ok(value) if value.eq_ignore_ascii_case("x64") => "x64",
        Ok(value) => panic!("unsupported RINE_FIXTURE_ARCH `{value}`; expected `x64` or `x86`"),
        Err(_) => DEFAULT_FIXTURE_ARCH,
    }
}

fn fixture_path_for_arch(name: &str, arch: &str) -> PathBuf {
    workspace_root()
        .join("tests/fixtures/bin")
        .join(arch)
        .join(format!("{name}.exe"))
}

/// The x86 helper runtime the build staged: `build-rine32`/`build-integration-
/// prereqs` build it for the i686 target, and a real x86 guest is dispatched
/// to it. When the build never built the helper, the tests that need it skip.
pub fn x86_helper() -> Option<PathBuf> {
    let candidate = workspace_root()
        .join("target/i686-unknown-linux-gnu/debug")
        .join("rine32");
    candidate.exists().then_some(candidate)
}

/// rine's logging is opt-in (issue #9). The helpers start the launcher with no
/// `RINE_LOG` at all, so a test that wants rine's log lines sets the directive
/// on its own run.
fn without_harness_logging(cmd: &mut Command) {
    cmd.env_remove(rine_types::config::LOG_ENV);
}

/// A canonical-env knob (issue #54) exported by the harness shell must not
/// leak into a guest run: a lane that pins knobs names them in its own env
/// arguments, so every other run starts with no knob set at all.
fn without_stray_canonical_knobs(cmd: &mut Command) {
    cmd.env_remove("RINE_CANONICAL_OS_BUILD");
    cmd.env_remove("RINE_CANONICAL_LOCALE");
    cmd.env_remove("RINE_CANONICAL_CODE_PAGE");
}

/// Runs a launched child (rine, or the differential lane's wine) with stdout
/// and stderr captured, but never waits forever: a wedged guest run (a hung
/// x86 helper child once stalled the whole suite for hours) fails its own
/// test instead of stalling every other one. The
/// run lives in its own process group, and when the beat expires — or an
/// orphaned grandchild keeps the pipes open after rine itself exits — the
/// whole group gets SIGKILL, so no orphan survives the failure.
pub fn run_with_bounded_time(mut cmd: Command) -> Output {
    const BEAT: Duration = Duration::from_secs(60);
    // A second beat for the pipe readers: rine waits on its helper to
    // finish before it exits, so a reader still waiting here belongs to an
    // orphaned grandchild that inherited the pipes.
    const DRAIN_BEAT: Duration = Duration::from_secs(5);

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // Make the child its own process-group leader in the forked child, so
    // one signal can take rine *and* its rine32 helper.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
            if libc::setpgid(0, 0) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let mut child = cmd
        .spawn()
        .expect("failed to start rine with a bounded run");
    let pgid = child.id() as i32;
    let mut stdout_pipe = child.stdout.take().expect("piped stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");

    // Read the pipes on their own threads so a grandchild filling the
    // pipes cannot wedge the wait below.
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = Vec::new();
        stdout_pipe
            .read_to_end(&mut stdout)
            .expect("draining rine's stdout");
        let _ = stdout_tx.send(stdout);
    });
    std::thread::spawn(move || {
        let mut stderr = Vec::new();
        stderr_pipe
            .read_to_end(&mut stderr)
            .expect("draining rine's stderr");
        let _ = stderr_tx.send(stderr);
    });

    let deadline = Instant::now() + BEAT;
    let mut status = None;
    while Instant::now() < deadline {
        if let Some(done) = child.try_wait().expect("try_wait on rine") {
            status = Some(done);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = status.unwrap_or_else(|| {
        // The run's group still holds rine and everything it spawned (the
        // rine32 helper); the negative pid kills all of them, not just the
        // stalled parent.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
        child.wait().expect("a killed run should end")
    });

    let stdout = recv_drained(&stdout_rx, pgid, DRAIN_BEAT);
    let stderr = recv_drained(&stderr_rx, pgid, DRAIN_BEAT);
    Output {
        status,
        stdout,
        stderr,
    }
}

/// Takes the drained pipe bytes, killing the run's group once more if an
/// orphan is still holding the pipe open on the far side.
fn recv_drained(rx: &std::sync::mpsc::Receiver<Vec<u8>>, pgid: i32, beat: Duration) -> Vec<u8> {
    rx.recv_timeout(beat).unwrap_or_else(|_| {
        // ESRCH is fine: the group may already be gone, and the readers
        // see EOF the moment its last members die.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
        rx.recv()
            .expect("the readers should end once the group dies")
    })
}

pub fn run_rine(fixture_path: &Path, extra_args: &[&str]) -> Output {
    let rine = env!("CARGO_BIN_EXE_rine");
    let mut cmd = Command::new(rine);
    cmd.arg(fixture_path);
    for arg in extra_args {
        cmd.arg(arg);
    }
    without_harness_logging(&mut cmd);
    without_stray_canonical_knobs(&mut cmd);
    if fixture_arch() == "x86"
        && std::env::var_os("RINE_RINE32_HELPER").is_none()
        && let Some(helper) = x86_helper()
    {
        cmd.env("RINE_RINE32_HELPER", helper);
    }
    run_with_bounded_time(cmd)
}

/// Runs the built `rine` with only its own flags, never a guest path: rine
/// answers some flags itself (issue #8 pins `--version`).
pub fn run_rine_flags(flags: &[&str]) -> Output {
    let rine = env!("CARGO_BIN_EXE_rine");
    let mut cmd = Command::new(rine);
    for flag in flags {
        cmd.arg(flag);
    }
    without_harness_logging(&mut cmd);
    without_stray_canonical_knobs(&mut cmd);
    run_with_bounded_time(cmd)
}

pub fn run_rine_with_env(
    fixture_path: &Path,
    extra_args: &[&str],
    envs: &[(&str, &str)],
) -> Output {
    let rine = env!("CARGO_BIN_EXE_rine");
    let mut cmd = Command::new(rine);
    cmd.arg(fixture_path);
    for arg in extra_args {
        cmd.arg(arg);
    }
    without_harness_logging(&mut cmd);
    without_stray_canonical_knobs(&mut cmd);
    if fixture_arch() == "x86"
        && std::env::var_os("RINE_RINE32_HELPER").is_none()
        && let Some(helper) = x86_helper()
    {
        cmd.env("RINE_RINE32_HELPER", helper);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    run_with_bounded_time(cmd)
}

pub fn unique_temp_dir(prefix: &str) -> PathBuf {
    // A clock counter alone is not unique: the suite runs a dozen lanes in
    // parallel and two nanosecond reads can land on the same value, and
    // lanes that then share one directory or dev socket race (issue #94).
    // The process id pins the run, and a per-call counter pins the call.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}-{ts}-{serial:03}"));
    std::fs::create_dir_all(&dir).expect("failed to create temp dir");
    dir
}

pub fn write_minimal_pe32(path: &Path) {
    let mut bytes = vec![0u8; 0x90];
    bytes[0..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&(0x80u32).to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    bytes[0x84..0x86].copy_from_slice(&(0x014cu16).to_le_bytes());
    std::fs::write(path, bytes).expect("failed to write minimal pe32 fixture");
}

pub fn assert_run(name: &str, expected_code: i32, expected_stdout: &str) {
    let output = run_rine(&fixture(name), &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code().unwrap_or(-1);

    assert_eq!(
        code, expected_code,
        "\n--- {name} ---\nexpected exit code {expected_code}, got {code}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_eq!(
        stdout.trim(),
        expected_stdout.trim(),
        "\n--- {name} ---\nstdout mismatch\nstderr:\n{stderr}"
    );
}

pub fn assert_exit_code(name: &str, expected_code: i32) {
    let output = run_rine(&fixture(name), &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code().unwrap_or(-1);

    assert_eq!(
        code, expected_code,
        "\n--- {name} ---\nexpected exit code {expected_code}, got {code}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[cfg(unix)]
pub fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let metadata = std::fs::metadata(path).expect("failed to stat helper script");
    let mut perms = metadata.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("failed to chmod helper script");
}

/// A captured run beside a bound dev socket: exit code, the guest's stdout
/// and stderr, and every event the run streamed, following the pattern the
/// fault-record lane set. The `ApiCall` recording lane (issue #34) and the
/// hook-lane tests (issue #63) stream their events through here.
pub struct Capture {
    pub exit_code: Option<i32>,
    pub stdout_text: String,
    // The differential lane (issue #81) reads the captured stderr in its own
    // test target; no integration lane does, and this target's copy of the
    // field would otherwise trip the dead-code lint.
    #[allow(dead_code)]
    pub stderr_text: String,
    pub events: Vec<rine_channel::DevEvent>,
}

/// Runs the named fixture beside a bound dev socket, collecting every event
/// the run streams.
pub fn run_captured(fixture_name: &str) -> Capture {
    run_captured_with_env(fixture_name, &[], &[])
}

/// Runs the fixture beside a bound dev socket, this variant handing the run
/// its extra arguments and environment: the provider-hook tests stage their
/// config file through the `--config` argument while they ride the socket.
pub fn run_captured_with_env(
    fixture_name: &str,
    extra_args: &[&str],
    envs: &[(&str, &str)],
) -> Capture {
    run_captured_path(&fixture(fixture_name), extra_args, envs)
}

/// Runs an arbitrary guest path beside a bound dev socket: the differential
/// lane (issue #81) drives its built conformance cases through this seam of
/// the CLI process, where a fixture name would pin them to the fixtures dir.
pub fn run_captured_path(binary: &Path, extra_args: &[&str], envs: &[(&str, &str)]) -> Capture {
    let socket_dir = unique_temp_dir("api-call-socket");
    let socket = socket_dir.join("dev.sock");
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            // A bind failure ends the reader with no events, not a panic:
            // the run's assertions below answer with the run's own output,
            // which says whether the child even reached its dev channel
            // (issue #94).
            match rine_channel::DevReceiver::from_listener(listener, &socket) {
                Ok(receiver) => receiver
                    .into_stream()
                    .filter_map(|event| event.ok())
                    .collect::<Vec<_>>(),
                Err(_) => Vec::new(),
            }
        }
    });
    let mut all_envs: Vec<(&str, &str)> = envs.to_vec();
    let socket_path = socket.to_str().expect("a temp path that is plain UTF-8");
    all_envs.push(("RINE_DEV_SOCKET", socket_path));
    let output = run_rine_with_env(binary, extra_args, &all_envs);
    // The run is over: its reader ends on the connection's EOF, but a run
    // that never reached its dev channel leaves the reader parked in its
    // first `accept`. This connect streams zero frames and closes, waking
    // the reader to finish and hand back what little the run streamed —
    // the lane then answers for its run with its own assertions instead of
    // stalling the suite (issue #94).
    wake_the_dev_socket_reader(&socket);
    let events = receiver.join().expect("the dev socket reader");
    let capture = Capture {
        exit_code: output.status.code(),
        stdout_text: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr_text: String::from_utf8_lossy(&output.stderr).into_owned(),
        events,
    };
    // A run the harness had to kill streamed no events at all: say so with
    // the run's own stderr, naming the wedged guest beside the beat that
    // killed it (issue #94). A guest wedged inside its budget answers with
    // its launcher's failure exit instead, so a `None` exit here is always
    // the outer group kill.
    if capture.exit_code.is_none() && capture.events.is_empty() {
        panic!(
            "the run hit the harness's 60s beat before reaching its dev \
             channel; stderr:\n{}",
            capture.stderr_text
        );
    }
    capture
}

/// Wakes a dev-socket reader parked in its first `accept` once the run it
/// belongs to is over: the connect streams zero frames and closes, so the
/// reader collects what the run streamed — nothing, if it never connected
/// — and ends. No lane waits on a dead run forever (issue #94);
/// `DevReceiver::bind`'s own beat is the safety net beside the readers
/// that a lane never re-wakes.
pub fn wake_the_dev_socket_reader(socket: &Path) {
    let _ = std::os::unix::net::UnixStream::connect(socket);
}

/// The `ApiCall` events for one DLL export, in the order the run streamed.
pub fn api_calls<'a>(events: &'a [DevEvent], dll: &str, name: &str) -> Vec<&'a DevEvent> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                DevEvent::ApiCall { dll: call_dll, name: call_name, .. }
                    if call_dll == dll && call_name == name
            )
        })
        .collect()
}
