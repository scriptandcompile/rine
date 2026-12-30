use std::time::Duration;

use super::common::{
    assert_run, fixture, fixture_arch, run_rine, run_rine_with_env, unique_temp_dir,
    wake_the_dev_socket_reader,
};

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

// A guest call site keeps the stack only 4-byte aligned — Windows x86-32's
// promise, not the SysV i386 host's. MSVC-built guests reached the host's
// partially wrapped exports through such frames and faulted on aligned
// SSE spills; Windows 95's notepad died this way inside LocalAlloc.
#[test]
fn misaligned_guest_calls() {
    assert_run(
        "misaligned_guest_calls",
        0,
        "local_alloc_from_misaligned_sites: ok\n\
         local_round_trip_under_misalignment: ok",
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

// The record-carrying lane's fixture (issue #78, roadmap R8g): the guest
// prints the record its own `VirtualQuery` answers for a VirtualAlloc'd
// region, on both arches, for the embed lane's answer-row comparison.
#[test]
fn region_query_record() {
    assert_run(
        "region_query_record",
        0,
        "region_query_record protect: 4\n\
         region_query_record state: 12288\n\
         region_query_record type: 131072\n\
         region_query_record: record live\n\
         region_query_record: done",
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
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("a bound dev socket");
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
    wake_the_dev_socket_reader(&socket);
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

    // The record the alloc traffic carried (issue #78, roadmap R8g): the
    // virtual region's row answers the same protection, state, type and
    // allocation base the guest's own `VirtualQuery` answers — the fixture
    // asserted the pair in `virtual_query`'s lane — and the heap region's
    // row, made by traffic the region table never heard of, names none.
    let virtual_row = answer
        .rows
        .iter()
        .find(|row| row.source == "VirtualAlloc")
        .expect("the guest's virtual region row");
    assert_eq!(
        (
            virtual_row.protect,
            virtual_row.state,
            virtual_row.region_type
        ),
        (Some(0x04), Some(0x3000), Some(0x20000)),
        "PAGE_READWRITE, MEM_COMMIT | MEM_RESERVE and MEM_PRIVATE ride the row",
    );
    assert_eq!(
        virtual_row.allocation_base,
        Some(virtual_row.address),
        "the row names the base the region was allocated at"
    );
    let heap_row = answer
        .rows
        .iter()
        .find(|row| row.source == "HeapAlloc")
        .expect("the guest's heap region row");
    assert_eq!(
        (
            heap_row.protect,
            heap_row.state,
            heap_row.region_type,
            heap_row.allocation_base
        ),
        (None, None, None, None),
        "a heap row names no region record",
    );

    // The manifest fields generalize into the answer (issue #76, roadmap
    // R8e): the run's pid beside the rows, and the total bytes they carry.
    assert_ne!(
        answer.pid,
        std::process::id(),
        "the pid the answer names belongs to the run, not the consumer reading the frame"
    );
    assert!(
        answer.total_bytes >= 4096 + 64,
        "the answer totals the bytes its live rows carry: {answer:?}",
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
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("a bound dev socket");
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
    wake_the_dev_socket_reader(&socket);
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

// The threads and children answers over the dev socket (issue #75,
// roadmap R8d): the run's thread traffic folds into the threads table and
// the CreateProcess handle traffic — beside the exit code `reap_child`
// streams — into the children table.
#[test]
fn threads_and_children_answer_over_the_dev_socket() {
    let lane = unique_temp_dir("state-socket-lane");
    let socket = lane.join("dev.sock");
    let socket_path = socket.to_str().expect("a plain socket path").to_owned();
    // The fixture's child exe arrives through the config's injected
    // environment: the guest env store hides the host's names unless a
    // session injects one (issue #68).
    let config = lane.join("state-child.toml");
    let child_exe = fixture("exit_code");
    std::fs::write(
        &config,
        format!(
            "[environment]\nRINE_STATE_CHILD = \"{}\"\n",
            child_exe.display()
        ),
    )
    .expect("a config that injects the child path");
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("a bound dev socket");
            let mut asked_at_create = false;
            let mut asked_at_child_exit = false;
            let mut asked_at_thread_exit = false;
            let mut asked_at_close = false;
            let mut answers: Vec<rine_channel::QueryAnswer> = Vec::new();
            let mut events: Vec<rine_channel::DevEvent> = Vec::new();
            // The worker thread and the child handles, as the run's own
            // traffic named them: the answers must carry the same ids.
            let mut worker: Option<(u32, i64)> = None;
            let mut child_handles: Vec<i64> = Vec::new();
            let mut closed_child_handles = 0;
            loop {
                match receiver.recv_frame() {
                    Ok(rine_channel::DevFrame::Event(event)) => {
                        match &event {
                            rine_channel::DevEvent::ThreadCreated {
                                handle,
                                thread_id,
                                entry_point,
                            } => {
                                // The main thread answers with the run's
                                // no-handle spelling; only the fixture's
                                // CreateThread lands a handle row.
                                if *handle != -2 {
                                    assert!(
                                        worker.is_none(),
                                        "the fixture creates exactly one worker thread"
                                    );
                                    assert_ne!(
                                        *entry_point, 0,
                                        "the traffic names the worker's entry point"
                                    );
                                    worker = Some((*thread_id, *handle));
                                }
                            }
                            rine_channel::DevEvent::HandleCreated {
                                handle,
                                detail,
                                kind,
                            } if *kind == "Process" => {
                                child_handles.push(*handle);
                                assert!(
                                    detail.starts_with("pid="),
                                    "the CreateProcess detail names the child's host pid: {detail}"
                                );
                                if !asked_at_create {
                                    asked_at_create = true;
                                    receiver
                                        .send_query(
                                            1,
                                            &rine_channel::StateQuery::Children { max_rows: 8 },
                                        )
                                        .expect("the live children query lands");
                                    receiver
                                        .send_query(
                                            2,
                                            &rine_channel::StateQuery::Threads { max_rows: 8 },
                                        )
                                        .expect("the live threads query lands");
                                }
                            }
                            rine_channel::DevEvent::ChildExited { .. } if !asked_at_child_exit => {
                                asked_at_child_exit = true;
                                receiver
                                    .send_query(
                                        3,
                                        &rine_channel::StateQuery::Children { max_rows: 8 },
                                    )
                                    .expect("the reaped children query lands");
                            }
                            rine_channel::DevEvent::ThreadExited { thread_id, .. }
                                if !asked_at_thread_exit
                                    && worker.is_some_and(|(id, _)| id == *thread_id) =>
                            {
                                asked_at_thread_exit = true;
                                receiver
                                    .send_query(
                                        4,
                                        &rine_channel::StateQuery::Threads { max_rows: 8 },
                                    )
                                    .expect("the exited threads query lands");
                            }
                            rine_channel::DevEvent::HandleClosed { handle }
                                if child_handles.contains(handle) =>
                            {
                                closed_child_handles += 1;
                                if closed_child_handles == child_handles.len() && !asked_at_close {
                                    asked_at_close = true;
                                    receiver
                                        .send_query(
                                            5,
                                            &rine_channel::StateQuery::Children { max_rows: 8 },
                                        )
                                        .expect("the post-close children query lands");
                                    receiver
                                        .send_query(
                                            6,
                                            &rine_channel::StateQuery::Threads { max_rows: 8 },
                                        )
                                        .expect("the post-close threads query lands");
                                }
                            }
                            _ => {}
                        }
                        events.push(event.clone());
                        if matches!(event, rine_channel::DevEvent::ProcessExited { .. }) {
                            break;
                        }
                    }
                    Ok(rine_channel::DevFrame::Answer(answer)) => answers.push(answer),
                    Err(e) => panic!("the dev connection lived until the run ended: {e}"),
                }
            }
            (answers, events, worker, child_handles)
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("state_query"),
        &["--config", config.to_str().expect("a plain config path")],
        &[
            ("RINE_DEV_SOCKET", socket_path.as_str()),
            (
                "RINE_RUN_RECORD",
                lane.join("run-record.json")
                    .to_str()
                    .expect("a plain record path"),
            ),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "the state-query run over the socket keeps its exit code, stderr:\n{stderr}"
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
    wake_the_dev_socket_reader(&socket);
    let (answers, events, worker, child_handles) = reader
        .join()
        .expect("the dev socket reader stayed live to the exit");
    let (worker_tid, worker_handle) = worker.expect("the fixture's worker thread named itself");

    let answer = |id: u64| {
        answers
            .iter()
            .find_map(|answer| match answer {
                rine_channel::QueryAnswer::Answer {
                    id: answer_id,
                    answer,
                } if *answer_id == id => Some(answer.clone()),
                _ => None,
            })
            .expect("the consumer's query reads its answer frame back")
    };
    let children = |id: u64| -> rine_channel::ChildrenAnswer {
        match answer(id) {
            rine_channel::StateAnswer::Children(children) => children,
            other => panic!("query {id} answered a children answer: {other:?}"),
        }
    };
    let threads = |id: u64| -> rine_channel::ThreadsAnswer {
        match answer(id) {
            rine_channel::StateAnswer::Threads(threads) => threads,
            other => panic!("query {id} answered a threads answer: {other:?}"),
        }
    };

    // The children answer mid-run: the child's host pid and both handles
    // the run was handed answer as live rows.
    let live_children = children(1);
    assert_eq!(
        live_children.format,
        rine_channel::ChildrenAnswer::FORMAT,
        "the socket answer names the children format version"
    );
    assert_eq!(live_children.cap, 8, "the answer names the row budget");
    let child_pid = events
        .iter()
        .find_map(|event| match event {
            rine_channel::DevEvent::ChildExited { pid, .. } => Some(*pid),
            _ => None,
        })
        .expect("the run streamed a child-exited event");
    for handle in &child_handles {
        assert!(
            live_children
                .rows
                .iter()
                .any(|row| row.handle == *handle && row.pid == child_pid),
            "the child handle {handle} answers mid-run with the host pid: {live_children:?}"
        );
    }

    // The threads answer mid-run: the worker row carries the very id the
    // run's ApiCall rows stamp beside their rows.
    let live_threads = threads(2);
    assert_eq!(
        live_threads.format,
        rine_channel::ThreadsAnswer::FORMAT,
        "the socket answer names the threads format version"
    );
    assert!(
        live_threads
            .rows
            .iter()
            .any(|row| row.thread_id == worker_tid && row.handle == worker_handle),
        "the worker thread answers with the id and handle its traffic named: {live_threads:?}"
    );
    let stamped: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            rine_channel::DevEvent::ApiCall { thread_id, .. } => Some(*thread_id),
            _ => None,
        })
        .collect();
    assert!(
        stamped.contains(&worker_tid),
        "the run stamped an ApiCall row with the worker's id — the threads answer enumerates the same id"
    );

    // The reaped child: the exit code `reap_child` streamed lands on the
    // child rows while the handles still answer.
    let reaped = children(3);
    let exit_traffic = events.iter().find_map(|event| match event {
        rine_channel::DevEvent::ChildExited { exit_code, .. } => Some(*exit_code),
        _ => None,
    });
    let child_rows: Vec<&rine_channel::ChildRow> = reaped
        .rows
        .iter()
        .filter(|row| row.pid == child_pid)
        .collect();
    assert!(
        !child_rows.is_empty() && child_rows.iter().all(|row| row.exit_code == exit_traffic),
        "the reaped child's exit code lands on its rows: {reaped:?}"
    );

    // The exited thread keeps its row, exit code stamped.
    let exited = threads(4);
    assert!(
        exited
            .rows
            .iter()
            .any(|row| row.thread_id == worker_tid && row.exit_code == Some(43)),
        "the worker's exit code lands on its row and the row answers on: {exited:?}"
    );

    // The closes drop the child rows, while the thread rows answer on.
    let after_close = children(5);
    assert!(
        !after_close
            .rows
            .iter()
            .any(|row| child_handles.contains(&row.handle)),
        "the closed child handles drop their rows: {after_close:?}"
    );
    let threads_after = threads(6);
    assert!(
        threads_after
            .rows
            .iter()
            .any(|row| row.thread_id == worker_tid && row.exit_code == Some(43)),
        "the thread row answers after the child handles closed: {threads_after:?}"
    );
    for id in &stamped {
        assert!(
            threads_after.rows.iter().any(|row| row.thread_id == *id),
            "every id an ApiCall row stamped names a thread the threads answer enumerates: {threads_after:?}"
        );
    }
}

// The TLS slots and fake TEB/PEB answers over the dev socket (issue #77,
// roadmap R8f): the run's TlsAlloc/TlsFree traffic folds into the slots
// table without any query touching the guest's TLS array, and the fake
// blocks the runtime's threading layer installed answer their two scalars.
#[test]
fn tls_slots_and_fake_blocks_answer_over_the_dev_socket() {
    let lane = unique_temp_dir("tls-socket-lane");
    let socket = lane.join("dev.sock");
    let socket_path = socket.to_str().expect("a plain socket path").to_owned();
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("a bound dev socket");
            let mut answers: Vec<rine_channel::QueryAnswer> = Vec::new();
            let mut events: Vec<rine_channel::DevEvent> = Vec::new();
            // The run's own TLS traffic, in arrival order: the answers must
            // enumerate exactly the indices the alloc rows allocated and
            // the free rows have not yet dropped.
            let mut allocated: Vec<u32> = Vec::new();
            let mut freed: Vec<u32> = Vec::new();
            let mut asked_at_first_free = false;
            let mut asked_at_second_free = false;
            loop {
                match receiver.recv_frame() {
                    Ok(rine_channel::DevFrame::Event(event)) => {
                        match &event {
                            rine_channel::DevEvent::TlsAllocated { index } => {
                                allocated.push(*index);
                            }
                            rine_channel::DevEvent::TlsFreed { index } => {
                                let frees = freed.len();
                                freed.push(*index);
                                if frees == 0 && !asked_at_first_free {
                                    asked_at_first_free = true;
                                    receiver
                                        .send_query(
                                            1,
                                            &rine_channel::StateQuery::TlsSlots { max_rows: 8 },
                                        )
                                        .expect("could not send the live-slots query");
                                    receiver
                                        .send_query(2, &rine_channel::StateQuery::TebPeb {})
                                        .expect("could not send the fake-blocks query");
                                } else if frees == 1 && !asked_at_second_free {
                                    asked_at_second_free = true;
                                    receiver
                                        .send_query(
                                            3,
                                            &rine_channel::StateQuery::TlsSlots { max_rows: 8 },
                                        )
                                        .expect("could not send the freed-slots query");
                                }
                            }
                            _ => {}
                        }
                        events.push(event.clone());
                        if matches!(event, rine_channel::DevEvent::ProcessExited { .. }) {
                            break;
                        }
                    }
                    Ok(rine_channel::DevFrame::Answer(answer)) => answers.push(answer),
                    Err(e) => panic!("the dev connection lived until the run ended: {e}"),
                }
            }
            (answers, events, allocated, freed)
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("tls_query"),
        &[] as &[&str],
        &[
            ("RINE_DEV_SOCKET", socket_path.as_str()),
            (
                "RINE_RUN_RECORD",
                lane.join("run-record.json")
                    .to_str()
                    .expect("a plain record path"),
            ),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "the tls-query run over the socket keeps its exit code, stderr:\n{stderr}"
    );
    for line in [
        "tls_query: first slot freed",
        "tls_query: two slots live",
        "tls_query: second slot freed",
        "tls_query: done",
    ] {
        assert!(
            stdout.contains(line),
            "the tls-query run printed {line} on stdout, stdout:\n{stdout}"
        );
    }
    wake_the_dev_socket_reader(&socket);
    let (answers, events, allocated, freed) = reader
        .join()
        .expect("the dev socket reader stayed live to the exit");
    assert!(!events.is_empty(), "expected TLS alloc and free events");

    let answer = |id: u64| {
        answers
            .iter()
            .find_map(|answer| match answer {
                rine_channel::QueryAnswer::Answer {
                    id: answer_id,
                    answer,
                } if *answer_id == id => Some(answer.clone()),
                _ => None,
            })
            .expect("the consumer's query reads its answer frame back")
    };
    let slots = |id: u64| -> rine_channel::TlsSlotsAnswer {
        match answer(id) {
            rine_channel::StateAnswer::TlsSlots(slots) => slots,
            other => panic!("query {id} returned the wrong answer type: {other:?}"),
        }
    };

    // The live-slots answer, beside the traffic: exactly the allocated
    // indices whose frees have not landed yet, ordered by index and
    // capped at the budget the query named beside its rows.
    let live = slots(1);
    assert_eq!(
        live.format,
        rine_channel::TlsSlotsAnswer::FORMAT,
        "the answer reports the TLS slots format version"
    );
    assert_eq!(live.cap, 8, "the answer reports the row budget");
    let expected: Vec<u32> = allocated
        .iter()
        .copied()
        .filter(|index| !freed[0..1].contains(index))
        .collect();
    let rows: Vec<u32> = live.rows.iter().map(|row| row.index).collect();
    assert_eq!(
        rows,
        expected.to_vec(),
        "the answer lists exactly the slots the run allocated and has not \
         freed, allocated: {allocated:?}, freed: {freed:?}"
    );

    // The fake blocks the run's threading layer installed answer as the
    // two scalars a segment-based guest read lands on. The launcher
    // records its x64 guest's blocks into its own store; an x86 guest's
    // blocks live in the helper runtime's store, and no consumer route
    // reaches that store until each runtime owns its own provider (R10).
    // So an x86 consumer sees the launcher report no scalars for its run.
    let blocks = match answer(2) {
        rine_channel::StateAnswer::TebPeb(blocks) => blocks,
        other => panic!("query 2 returned the wrong answer type: {other:?}"),
    };
    assert_eq!(
        blocks.format,
        rine_channel::TebPebAnswer::FORMAT,
        "the answer reports the fake TEB/PEB format version"
    );
    if fixture_arch() == "x64" {
        let (teb, peb) = (blocks.teb, blocks.peb);
        assert!(
            teb.is_some_and(|teb| teb != 0) && peb.is_some_and(|peb| peb != 0),
            "the launcher's store has the fake-block bases it installed: {blocks:?}"
        );
    } else {
        assert_eq!(
            blocks.teb.is_some(),
            blocks.peb.is_some(),
            "the fake-block answer carries the installed pair whole: {blocks:?}"
        );
    }

    // The freed-slots answer: the second free dropped its slot while the
    // third still answers.
    let after_free = slots(3);
    let expected: Vec<u32> = allocated
        .iter()
        .copied()
        .filter(|index| !freed[0..2].contains(index))
        .collect();
    let rows: Vec<u32> = after_free.rows.iter().map(|row| row.index).collect();
    assert_eq!(
        rows, expected,
        "the answer reflects each free as soon as its row arrives: {after_free:?}"
    );
    assert!(
        rows.len() < allocated.len(),
        "the answer has fewer rows than allocations: {allocated:?} -> {freed:?}"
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

// The windows and GDI objects answers over the dev socket (issue #79,
// roadmap R8h): the run's window-handle traffic already spells a window's
// class, title and parent link, and its GDI handle and SelectObject traffic
// spell each object's kind beside the device context that selects it, so
// the answers enumerate both without any query touching guest bytes.
#[test]
fn windows_and_gdi_objects_answer_over_the_dev_socket() {
    let lane = unique_temp_dir("window-gdi-socket-lane");
    let socket = lane.join("dev.sock");
    let socket_path = socket.to_str().expect("a plain socket path").to_owned();
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let reader = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let mut receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("a bound dev socket");
            let mut asked_while_live = false;
            let mut asked_at_the_destroy = false;
            let mut answers: Vec<rine_channel::QueryAnswer> = Vec::new();
            // The run's own window and GDI traffic, in arrival order: the
            // answers must enumerate exactly the HWNDs and objects the
            // traffic created, and the selection must land on the object
            // the fixture's device context selected.
            let mut brush: Option<i64> = None;
            let mut windows: Vec<i64> = Vec::new();
            loop {
                match receiver.recv_frame() {
                    Ok(rine_channel::DevFrame::Event(event)) => {
                        match &event {
                            rine_channel::DevEvent::HandleCreated { kind, handle, .. } => {
                                match kind.as_str() {
                                    "Window" => windows.push(*handle),
                                    "GdiBrush" => brush = Some(*handle),
                                    _ => {}
                                }
                            }
                            rine_channel::DevEvent::ObjectSelected { object, .. }
                                if !asked_while_live && Some(*object) == brush =>
                            {
                                // The brush selection is the fixture's last
                                // GDI step: the bridge folds a row before it
                                // streams, so this frame guarantees the store
                                // already holds the windows and objects.
                                asked_while_live = true;
                                receiver
                                    .send_query(
                                        1,
                                        &rine_channel::StateQuery::Windows { max_rows: 8 },
                                    )
                                    .expect("the live windows query lands on the connection");
                                receiver
                                    .send_query(
                                        2,
                                        &rine_channel::StateQuery::GdiObjects { max_rows: 8 },
                                    )
                                    .expect("the live GDI objects query lands on the connection");
                            }
                            rine_channel::DevEvent::HandleClosed { handle }
                                if !asked_at_the_destroy && windows.contains(handle) =>
                            {
                                asked_at_the_destroy = true;
                                receiver
                                    .send_query(
                                        3,
                                        &rine_channel::StateQuery::Windows { max_rows: 8 },
                                    )
                                    .expect(
                                        "the post-destroy windows query lands on the connection",
                                    );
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
            (answers, windows)
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("window_gdi_query"),
        &[],
        &[("RINE_DEV_SOCKET", socket_path.as_str())],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "the window/GDI-query run over the socket keeps its exit code, stderr:\n{stderr}"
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
    wake_the_dev_socket_reader(&socket);
    let (answers, run_windows) = reader
        .join()
        .expect("the dev socket reader stayed live to the exit");

    let windows_of = |id: u64| {
        answers
            .iter()
            .find_map(|answer| match answer {
                rine_channel::QueryAnswer::Answer {
                    id: answer_id,
                    answer: rine_channel::StateAnswer::Windows(windows),
                } if *answer_id == id => Some(windows.clone()),
                _ => None,
            })
            .expect("the consumer's windows query reads its answer frame back")
    };
    let objects_of = |id: u64| {
        answers
            .iter()
            .find_map(|answer| match answer {
                rine_channel::QueryAnswer::Answer {
                    id: answer_id,
                    answer: rine_channel::StateAnswer::GdiObjects(objects),
                } if *answer_id == id => Some(objects.clone()),
                _ => None,
            })
            .expect("the consumer's GDI objects query reads its answer frame back")
    };
    let live = windows_of(1);
    let objects = objects_of(2);
    let after_destroy = windows_of(3);

    assert_eq!(
        live.format,
        rine_channel::WindowsAnswer::FORMAT,
        "the socket answer names its windows format version"
    );
    assert_eq!(
        live.cap, 8,
        "the answer names the row budget the query declared"
    );
    assert_eq!(
        objects.format,
        rine_channel::GdiObjectsAnswer::FORMAT,
        "the socket answer names its GDI objects format version"
    );
    assert_eq!(
        objects.cap, 8,
        "the objects answer names the row budget the query declared"
    );

    // The windows answer enumerates the run's two windows: the class and
    // title the create traffic spelled, and the child's parent link beside
    // the overlapped window that answers none.
    let title = |row: &rine_channel::WindowRow| row.title.to_owned();
    let parent_row = live
        .rows
        .iter()
        .find(|row| title(row) == "Query Parent")
        .expect("the overlapped window answers as a live row");
    let child_row = live
        .rows
        .iter()
        .find(|row| title(row) == "Query Child")
        .expect("the child window answers as a live row");
    assert_eq!(child_row.class_name, "QueryWindowClass");
    assert_eq!(child_row.parent, Some(parent_row.hwnd));
    assert_eq!(
        parent_row.parent, None,
        "the overlapped window answers no parent link"
    );
    let mut window_handles: Vec<i64> = live.rows.iter().map(|row| row.hwnd).collect();
    window_handles.sort();
    let mut created: Vec<i64> = run_windows;
    created.sort();
    assert_eq!(
        window_handles, created,
        "the windows answer enumerates exactly the HWNDs the run's traffic created"
    );

    // The GDI objects answer enumerates the fixture's objects by kind, each
    // naming the device context its SelectObject traffic named.
    let brush_row = objects
        .rows
        .iter()
        .find(|row| row.kind == "GdiBrush")
        .expect("the fixture's brush answers as a live object row");
    let dc = brush_row
        .selected_by
        .expect("the brush row names the device context that selects it");
    let bitmap_row = objects
        .rows
        .iter()
        .find(|row| row.kind == "GdiBitmap" && row.selected_by == Some(dc))
        .expect("a bitmap the fixture's device context selected answers as a live row");
    assert_eq!(bitmap_row.selected_by, Some(dc));

    // The child window's destroy lands on the answer the moment its traffic
    // does: the child is gone, the overlapped window remains.
    assert!(
        !after_destroy
            .rows
            .iter()
            .any(|row| title(row) == "Query Child"),
        "the destroyed child window is gone: {after_destroy:?}"
    );
    assert!(
        after_destroy
            .rows
            .iter()
            .any(|row| title(row) == "Query Parent"),
        "the still-open overlapped window answers on: {after_destroy:?}"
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
