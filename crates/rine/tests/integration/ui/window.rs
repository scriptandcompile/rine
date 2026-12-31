use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

use crate::common::{assert_run, fixture, run_rine};

#[test]
fn test_window_basic() {
    assert_run(
        "window_basic",
        0,
        "PASS: RegisterClassExA\n\
         PASS: CreateWindowExA\n\
         PASS: DestroyWindow\n\
         PASS: UnregisterClassA\n\
         All window basic tests passed",
    );
}

#[test]
fn test_window_messages() {
    assert_run(
        "window_messages",
        0,
        "PASS: PostMessageA\n\
         PASS: PeekMessageA (PM_NOREMOVE)\n\
         PASS: PeekMessageA (PM_REMOVE)\n\
         PASS: Queue empty after removal\n\
         PASS: PostQuitMessage\n\
         PASS: WM_QUIT received with correct exit code\n\
         All message tests passed",
    );
}

#[test]
fn test_window_text() {
    assert_run(
        "window_text",
        0,
        "PASS: CreateWindowExA\n\
         PASS: GetWindowTextLengthA (initial)\n\
         PASS: GetWindowTextA (initial)\n\
         PASS: SetWindowTextA\n\
         PASS: GetWindowTextLengthA (after set)\n\
         PASS: GetWindowTextA (after set)\n\
         PASS: GetWindowTextA (buffer truncation)\n\
         All window text tests passed",
    );
}

#[test]
fn test_window_show() {
    assert_run(
        "window_show",
        0,
        "PASS: CreateWindowExA\n\
         PASS: ShowWindow with SW_SHOW (was not visible)\n\
         PASS: ShowWindow with SW_HIDE (was visible)\n\
         PASS: ShowWindow with SW_HIDE (already hidden)\n\
         PASS: UpdateWindow\n\
         All window show tests passed",
    );
}

#[test]
fn test_window_message_loop() {
    assert_run(
        "window_message_loop",
        0,
        "PASS: LoadCursorA predefined ids\n\
         PASS: PeekMessageA answers an empty queue\n\
         PASS: CreateWindowExA dispatched WM_CREATE, WM_MOVE, WM_SIZE\n\
         PASS: PeekMessageA sees the posted queue\n\
         PASS: message loop pumped the first paint\n\
         PASS: DestroyWindow dispatched WM_DESTROY\n\
         All window message loop tests passed",
    );
}

/// The geometry probe opens a visible 320x240 window and pumps the message
/// queue for a beat. While the probe runs, watch the X11 display from this
/// test process and check the visible window — the winit client plus
/// whatever title bar and borders the window manager decorates on top of it
/// — answers at the 320x240 the guest called `CreateWindowExA` with, on
/// every window manager from a mutter-class compositor down to a bare Xvfb.
#[test]
fn test_window_geometry() {
    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 240;

    let exe = fixture("window_geometry");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(run_rine(&exe, &[])).unwrap());

    let mut last_seen = String::from("never mapped");
    let mut stable_matches = 0;
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline && stable_matches < 3 {
        if let Some((outer, frame)) = probe_window_geometry("Geometry Probe Window") {
            if outer == (WIDTH, HEIGHT) {
                stable_matches += 1;
            } else {
                stable_matches = 0;
                last_seen = match frame {
                    Some((fw, fh)) => format!("{outer:?} with a decorated frame of {fw}x{fh}"),
                    None => format!("{outer:?}, no decorated frame"),
                };
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let output = receiver.recv().expect("the probe run ended");
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert_eq!(
        output.status.code().unwrap_or(-1),
        0,
        "--- window_geometry ---\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(stdout, "All window geometry tests passed");
    assert_eq!(
        stable_matches, 3,
        "window_geometry: the visible window never settled at 320x240 (last seen: {last_seen})"
    );
}

/// The notepad frame probe (issues #128 and #131): the fixture creates the
/// frame with the shape the Windows 95 notepad uses, builds its caption on
/// the caption chain the real guest runs (`LoadStringA` parts into one
/// `LocalAlloc` block, a shrinking `LocalReAlloc`, concatenation back out of
/// it), sets the edit control's text row through `WM_SETTEXT`, and rewrites
/// the caption with `SetWindowTextA`. While it runs, watch the X11 display
/// for the caption the guest set — the title bar answering what the guest
/// set is what the first notepad frame needs — and after the run, check the
/// in-process answers for the edit text roundtrip and caption. Where the
/// caption never lands, the chain's own PASS lines and this failure name the
/// first stage that fails on the caption path rather than leaving it to be
/// guessed.
#[test]
fn test_notepad_frame_probe() {
    let exe = fixture("notepad_frame");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(run_rine(&exe, &[])).unwrap());

    let mut caption_seen = false;
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline {
        if probe_window_geometry("Notepad Caption Answer").is_some() {
            caption_seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let output = receiver.recv().expect("the probe run ended");
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert_eq!(
        output.status.code().unwrap_or(-1),
        0,
        "--- notepad_frame ---\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(
        stdout,
        "PASS: the caption parts loaded into the LocalAlloc block\n\
         PASS: the shrinking LocalReAlloc carried the loaded strings\n\
         PASS: the parts concatenated into a caption\n\
         PASS: SetWindowTextA rewrote the caption\n\
         PASS: WM_SETTEXT stored the edit row\n\
         PASS: WM_GETTEXT read the edit row back\n\
         All notepad frame tests passed"
    );
    assert!(
        caption_seen,
        "notepad_frame: the caption never reached the X display. \
         the fixture's PASS lines say the caption chain answered in process, \
         so the window host never published it. \
         when the chain dies before SetWindowTextA the fixture's FAIL line names the stage"
    );
}

/// `(outer, Some(frame))`, where `outer` is the size the screen shows and
/// `frame` is the title bar and borders the window manager added.
type ProbeGeometry = ((u32, u32), Option<(u32, u32)>);

/// The size the screen shows for the window named `title`: its winit
/// client plus whatever title bar and borders the window manager publishes
/// in `_NET_FRAME_EXTENTS`, as `(outer, Some(frame))`, or `(outer, None)`
/// when nothing decorates the window.
fn probe_window_geometry(title: &str) -> Option<ProbeGeometry> {
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let frame_extents_atom = conn
        .intern_atom(false, b"_NET_FRAME_EXTENTS")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let name_atom = conn
        .intern_atom(false, b"_NET_WM_NAME")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let legacy_name_atom = conn.intern_atom(false, b"WM_NAME").ok()?.reply().ok()?.atom;

    // Breadth-first hunt for the guest's window through the display tree.
    // The title may sit in `_NET_WM_NAME` or in the legacy `WM_NAME`
    // property: check both.
    let title_of = |window: u32| -> Option<String> {
        for name in [name_atom, legacy_name_atom] {
            let Ok(cookie) = conn.get_property(false, window, name, AtomEnum::ANY, 0, 1024) else {
                continue;
            };
            let Ok(reply) = cookie.reply() else {
                continue;
            };
            if !reply.value.is_empty() {
                return Some(String::from_utf8_lossy(&reply.value).into_owned());
            }
        }
        None
    };
    let mut probe = None;
    let mut frontier = vec![conn.setup().roots[screen_num].root];
    while !frontier.is_empty() && probe.is_none() {
        let mut next = Vec::new();
        for parent in frontier {
            let Some(cookie) = conn.query_tree(parent).ok() else {
                continue;
            };
            let Ok(tree) = cookie.reply() else {
                continue;
            };
            for child in tree.children {
                if title_of(child).as_deref() == Some(title) {
                    probe = Some(child);
                    break;
                }
                next.push(child);
            }
            if probe.is_some() {
                break;
            }
        }
        frontier = next;
    }
    let probe = probe?;

    let geometry = conn.get_geometry(probe).ok()?.reply().ok()?;
    let client = (u32::from(geometry.width), u32::from(geometry.height));

    // The decorated frame is the difference between the winit client
    // `fit_outer_sizes` leaves behind and the whole window the screen
    // shows; no property means no window manager decorated this window.
    let Ok(cookie) = conn.get_property(false, probe, frame_extents_atom, AtomEnum::ANY, 0, 4)
    else {
        return Some((client, None));
    };
    let Ok(property) = cookie.reply() else {
        return Some((client, None));
    };
    if property.value.len() != 16 {
        return Some((client, None));
    }
    let cards: Vec<i32> = property
        .value
        .chunks(4)
        .map(|bytes| {
            let Ok(card): Result<[u8; 4], _> = bytes.try_into() else {
                return 0;
            };
            i32::from_ne_bytes(card)
        })
        .collect();
    // `left, right, top, bottom` as the window manager publishes them;
    // the whole window on screen is the winit client plus that frame.
    let frame = (
        u32::try_from(cards[0].max(0) + cards[1].max(0)).unwrap_or(0),
        u32::try_from(cards[2].max(0) + cards[3].max(0)).unwrap_or(0),
    );
    Some(((client.0 + frame.0, client.1 + frame.1), Some(frame)))
}
