use std::time::Duration;

use super::common::{assert_run, fixture, run_rine, run_rine_with_env, unique_temp_dir};

#[test]
fn process_threads() {
    assert_run(
        "process_threads",
        0,
        "pid: ok\n\
         pseudo_handle: ok\n\
         thread_exit: ok\n\
         thread_param: ok\n\
         wait_multiple: ok\n\
         wait_timeout: ok\n\
         sleep: ok",
    );
}

#[test]
fn create_process() {
    assert_run("create_process", 0, "CreateProcessA ok\n");
}

#[test]
fn sync_primitives() {
    assert_run(
        "sync_primitives",
        0,
        "cs: ok\n\
         events: ok\n\
         events_w: ok\n\
         auto_reset: ok\n\
         auto_reset_w: ok\n\
         mutex: ok\n\
         mutex_w: ok\n\
         mutex_recursive: ok\n\
         mutex_recursive_w: ok\n\
         semaphore: ok\n\
         semaphore_w: ok\n\
         sem_release: ok\n\
         sem_release_w: ok",
    );
}

#[test]
fn heap_memory() {
    assert_run(
        "heap_memory",
        0,
        "heap_alloc_free: ok\n\
         heap_zero_memory: ok\n\
         heap_realloc: ok\n\
         heap_create_destroy: ok\n\
         virtual_alloc_free: ok\n\
         virtual_alloc_large: ok\n\
         multiple_allocs: ok",
    );
}

// The region-map lane's fixture (issue #72, roadmap R8a): the guest keeps
// a heap region and a virtual region live across a sleep, and the
// embedding lane's driver thread answers the region map query mid-run.
#[test]
fn region_query() {
    assert_run(
        "region_query",
        0,
        "region_query: regions live\nregion_query: done",
    );
}

// The handle-table query lane's fixture (issue #74, roadmap R8c): the
// guest opens an event and a mutex handle, keeps them live across a
// sleep, then closes the event mid-run.
#[test]
fn handle_query() {
    assert_run(
        "handle_query",
        0,
        "handle_query: handles live\n\
         handle_query: event closed\n\
         handle_query: done",
    );
}

/// Issue #73 (roadmap R8b): the dev socket answers the query beside its
/// events. A consumer writes a length-prefixed query frame on the
/// accepted connection and reads its answer frame back: the answer lands
/// between the event rows around it, a query the run cannot answer comes
/// back as a typed refusal, and the rows end in a clean EOF where the
/// bridge shuts its write half at `ProcessExited`. The bridge's socket
/// side is the answerer on the run's own arch: the launcher's own bridge
/// on x64, and the helper runtime's bridge for the x86 guest.
#[test]
fn region_map_query_answers_over_the_dev_socket() {
    let lane = unique_temp_dir("region-socket-lane");
    let socket = lane.join("dev.sock");
    let socket_path = socket.to_str().expect("a plain socket path").to_owned();
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver =
                rine_channel::DevReceiver::bind(&socket).expect("a bound dev socket");
            // Frame slots recorded as they arrive: the interleaving pin.
            let mut order: Vec<&'static str> = Vec::new();
            let mut answers: Vec<rine_channel::QueryAnswer> = Vec::new();
            let mut asked = false;
            loop {
                match receiver.recv_frame() {
                    Ok(rine_channel::DevFrame::Event(event)) => {
                        let exited = matches!(event, rine_channel::DevEvent::ProcessExited { .. });
                        let page_live = matches!(
                            event,
                            rine_channel::DevEvent::MemoryAllocated { source, size: 4096, .. }
                                if source == "VirtualAlloc"
                        );
                        order.push(if exited {
                            "exit"
                        } else if page_live {
                            "alloc"
                        } else {
                            "event"
                        });
                        // Mid-run, while the fixture sleeps on its live regions,
                        // the consumer asks twice: the region map query itself,
                        // and a forged query kind no provider can answer.
                        if page_live && !asked {
                            asked = true;
                            receiver
                                .send_query(1, &rine_channel::StateQuery::RegionMap { max_rows: 8 })
                                .expect("the query frame lands on the connection");
                            receiver
                                .send_raw(&serde_json::json!({
                                    "id": 2,
                                    "query": { "query": "handle-table" },
                                }))
                                .expect("the forged query lands beside it");
                        }
                        if exited {
                            break;
                        }
                    }
                    Ok(rine_channel::DevFrame::Answer(answer)) => {
                        let refused = matches!(answer, rine_channel::QueryAnswer::Refused { .. });
                        order.push(if refused { "refusal" } else { "answer" });
                        answers.push(answer);
                    }
                    Err(e) => panic!("the dev connection lived until the run ended: {e}"),
                }
            }
            // The socket's answer lane ends where the bridge's write-half
            // shutdown closed it: the receiver sees a clean EOF, never a hang.
            let eof = receiver
                .recv_frame()
                .expect_err("the closed write half ends the rows");
            assert_eq!(
                eof.kind(),
                std::io::ErrorKind::UnexpectedEof,
                "the receiver sees a clean EOF"
            );
            (order, answers)
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("region_query"),
        &[],
        &[("RINE_DEV_SOCKET", socket_path.as_str())],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "the region-query run over the socket keeps its exit code, stderr:\n{stderr}"
    );
    let (order, answers) = reader
        .join()
        .expect("the dev socket reader stayed live to the exit");

    // The answer: the same struct the embedding lane returns, cap named,
    // live regions rows.
    let answer = answers
        .iter()
        .find_map(|answer| match answer {
            rine_channel::QueryAnswer::Answer {
                answer: rine_channel::StateAnswer::RegionMap(map),
                ..
            } => Some(map),
            _ => None,
        })
        .expect("a consumer's length-prefixed query reads its answer frame back");
    assert_eq!(
        answer.format,
        rine_channel::RegionMapAnswer::FORMAT,
        "the socket answer names its format version"
    );
    assert_eq!(
        answer.cap, 8,
        "the answer names the row budget the query declared"
    );
    let carries = |want: &str, size: u64| {
        answer
            .rows
            .iter()
            .any(|row| row.size == size && row.source == want)
    };
    assert!(
        carries("VirtualAlloc", 4096),
        "the answer carries the guest's virtual region: {answer:?}"
    );
    assert!(
        carries("HeapAlloc", 64),
        "the answer carries the guest's heap region: {answer:?}"
    );

    // A query the run cannot answer: typed refusal, and the very
    // connection that refused kept streaming to the run's end.
    let refusal = answers
        .iter()
        .find_map(|answer| match answer {
            rine_channel::QueryAnswer::Refused {
                id: 2,
                query,
                reason,
            } => Some((query.clone(), reason.clone())),
            _ => None,
        })
        .expect("a query the run cannot answer comes back a typed refusal");
    assert_eq!(
        refusal.0, "handle-table",
        "the refusal names the query it refused"
    );
    assert!(!refusal.1.is_empty(), "and says why the run cannot answer");

    // The interleaving pin: the answer frame landed between the event
    // rows around it, and both frames rode before the run's last row.
    let last_alloc = order
        .iter()
        .rposition(|slot| *slot == "alloc")
        .expect("the run streamed its alloc rows");
    let answer_at = order
        .iter()
        .rposition(|slot| *slot == "answer")
        .expect("the answer frame rode the stream");
    let refusal_at = order
        .iter()
        .rposition(|slot| *slot == "refusal")
        .expect("the refusal frame rode the stream");
    let exit_at = order
        .iter()
        .rposition(|slot| *slot == "exit")
        .expect("the run ended over the socket");
    assert!(
        answer_at > last_alloc && answer_at < exit_at,
        "the answer lands between the event rows around it: {order:?}"
    );
    assert!(
        answer_at < refusal_at && refusal_at < exit_at,
        "the refusal rides beside the answer, before the run's last row: {order:?}"
    );
}

/// Issue #74 (roadmap R8c): the dev socket answers the handle-table query
/// beside its events. The fixture's open handles answer with the kind and
/// the detail the handle traffic spelled; a query issued after the guest's
/// `CloseHandle` shows the handle gone; and both answers carry their
/// format version. The bridge's socket side is the answerer on the run's
/// own arch: the launcher's own bridge on x64, the helper runtime's for
/// the x86 guest.
#[test]
fn handle_table_query_answers_over_the_dev_socket() {
    let lane = unique_temp_dir("handle-socket-lane");
    let socket = lane.join("dev.sock");
    let socket_path = socket.to_str().expect("a plain socket path").to_owned();
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver =
                rine_channel::DevReceiver::bind(&socket).expect("a bound dev socket");
            let mut asked_while_live = false;
            let mut asked_at_the_close = false;
            let mut answers: Vec<rine_channel::QueryAnswer> = Vec::new();
            loop {
                match receiver.recv_frame() {
                    Ok(rine_channel::DevFrame::Event(event)) => {
                        // Mid-run, while the fixture sleeps on its open
                        // handles, the consumer asks the handle table; and
                        // once more the moment the event's close lands. The
                        // ask waits for the mutex's row, the fixture's
                        // second creation: the bridge folds a row before it
                        // streams, so that frame guarantees the store already
                        // holds both handles.
                        match &event {
                            rine_channel::DevEvent::HandleCreated { kind, .. }
                                if kind == "Mutex" && !asked_while_live =>
                            {
                                asked_while_live = true;
                                receiver
                                    .send_query(
                                        1,
                                        &rine_channel::StateQuery::HandleTable { max_rows: 8 },
                                    )
                                    .expect("the live query lands on the connection");
                            }
                            rine_channel::DevEvent::HandleClosed { .. } if !asked_at_the_close => {
                                asked_at_the_close = true;
                                receiver
                                    .send_query(
                                        2,
                                        &rine_channel::StateQuery::HandleTable { max_rows: 8 },
                                    )
                                    .expect("the post-close query lands on the connection");
                            }
                            _ => {}
                        }
                        if matches!(event, rine_channel::DevEvent::ProcessExited { .. }) {
                            break;
                        }
                    }
                    Ok(rine_channel::DevFrame::Answer(answer)) => answers.push(answer),
                    Err(e) => panic!("the dev connection lived until the run ended: {e}"),
                }
            }
            answers
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("handle_query"),
        &[],
        &[("RINE_DEV_SOCKET", socket_path.as_str())],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "the handle-query run over the socket keeps its exit code, stderr:\n{stderr}"
    );
    let answers = reader
        .join()
        .expect("the dev socket reader stayed live to the exit");

    let table = |id: u64| {
        answers
            .iter()
            .find_map(|answer| match answer {
                rine_channel::QueryAnswer::Answer {
                    id: answer_id,
                    answer: rine_channel::StateAnswer::HandleTable(table),
                } if *answer_id == id => Some(table.clone()),
                _ => None,
            })
            .expect("the consumer's query reads its answer frame back")
    };
    let live = table(1);
    let after_close = table(2);

    for answer in [&live, &after_close] {
        assert_eq!(
            answer.format,
            rine_channel::HandleTableAnswer::FORMAT,
            "the socket answer names its format version"
        );
        assert_eq!(
            answer.cap, 8,
            "the answer names the row budget the query declared"
        );
    }

    let carries = |answer: &rine_channel::HandleTableAnswer, kind: &str, detail: &str| {
        answer
            .rows
            .iter()
            .any(|row| row.kind == kind && row.detail == detail)
    };
    assert!(
        carries(&live, "Event", "manual-reset"),
        "the open event answers with the kind and detail the traffic spelled: {live:?}"
    );
    assert!(
        carries(&live, "Mutex", "(unnamed)"),
        "the open mutex answers too: {live:?}"
    );
    assert!(
        !carries(&after_close, "Event", "manual-reset"),
        "a query issued after the fixture's CloseHandle shows the handle gone: {after_close:?}"
    );
    assert!(
        carries(&after_close, "Mutex", "(unnamed)"),
        "and the still-open handle answers on: {after_close:?}"
    );
}

#[test]
fn virtual_query() {
    assert_run(
        "virtual_query",
        0,
        "allocated_region: ok\n\
         free_range: ok\n\
         image_region: ok\n\
         loaded_image_region: ok",
    );
}

#[test]
fn virtual_protect() {
    assert_run(
        "virtual_protect",
        0,
        "prior_protection: ok\n\
         guard_commit: ok\n\
         guard_alloc: ok",
    );
}

#[test]
fn registry_ops() {
    assert_run(
        "registry_ops",
        0,
        "reg_open_existing: ok\n\
         reg_open_missing: ok\n\
         reg_query_dword: ok\n\
         reg_query_string: ok\n\
         reg_create_set_query: ok\n\
         reg_set_string: ok\n\
         reg_close_predefined: ok",
    );
}

#[test]
fn env_ops() {
    assert_run(
        "env_ops",
        0,
        "get_existing: ok\n\
         get_missing: ok\n\
         get_small_buffer: ok\n\
         set_and_get: ok\n\
         set_delete: ok\n\
         case_insensitive: ok\n\
         expand: ok\n\
         expand_undefined: ok\n\
         get_strings_w: ok",
    );
}

#[test]
fn env_session_control() {
    // Issue #68: a run with no session environment control keeps today's
    // environment view — the store's seeded Windows variables answer, and a
    // name no session handed the run hides from the guest. The named-config
    // and session-input lanes ride `env_session_control.rs`.
    assert_run(
        "env_session_control",
        0,
        "injected_a: absent\n\
         injected_w: absent\n\
         allowlisted_a: absent\n\
         hidden_a: absent\n\
         config_override: absent\n\
         seed_os: Windows_NT\n\
         block_injected: 0\n\
         block_allowlisted: 0\n\
         block_hidden: 0",
    );
}

#[test]
fn last_error() {
    assert_run(
        "last_error",
        0,
        "last_error_roundtrip: ok\n\
         last_error_overwrite: ok\n\
         last_error_thread_local: ok",
    );
}

#[test]
fn get_exit_code_process_last_error() {
    assert_run(
        "get_exit_code_process_last_error",
        0,
        "get_exit_code_process_null_out_error: ok\n\
         get_exit_code_process_invalid_handle_error: ok",
    );
}

#[test]
fn set_unhandled_exception_filter() {
    let output = run_rine(&fixture("set_unhandled_exception_filter"), &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code().unwrap_or(-1);

    assert_eq!(
        code, 139,
        "expected SIGSEGV-style exit code 139\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("seh_filter_called: ok"),
        "expected filter marker in stdout\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}
