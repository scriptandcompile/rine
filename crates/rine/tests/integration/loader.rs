use super::common::{
    assert_run, fixture, run_rine, run_rine_with_env, unique_temp_dir, wake_the_dev_socket_reader,
};

#[test]
fn delay_imports() {
    // A delay-import directory the build appends to the exe names
    // kernel32.dll, which rine implements, and delay_lib.dll, which ships
    // beside the exe with no plugin to implement it. rine parses the
    // directory itself and resolves it as the image maps: every delay IAT
    // slot holds a function address by the entry point (the loader wrote
    // it), and the kernel32 slots answer for both the lookup-table entry
    // by name and by ordinal number. The unimplemented DLL gets stubbed
    // resolution, not a failed load: its slot holds the registry's
    // fallback stub, and the guest only checks the address — calling
    // through the stub ends the process.
    assert_run(
        "delay_imports",
        0,
        "delay_directory_names_dlls: ok\n\
         delay_iat_bound_before_entry: ok\n\
         delay_implemented_call: ok\n\
         delay_unimplemented_dll_stubbed: ok",
    );
}

#[test]
fn delay_dlls_answer_in_the_resolution_summary() {
    // The resolution summary names every delay DLL the directory carries,
    // beside the ordinary imports and with its maturity counts: the
    // kernel32.dll entry resolves both thunks, and the delay_lib.dll entry
    // counts the unimplemented lookup it stubbed.
    let default_stderr = {
        let default = run_rine(&fixture("delay_imports"), &[]);
        String::from_utf8_lossy(&default.stderr).into_owned()
    };
    assert!(
        default_stderr.is_empty(),
        "a default run keeps rine's delay logs off the wire:\n{default_stderr}"
    );
    let output = run_rine_with_env(&fixture("delay_imports"), &[], &[("RUST_LOG", "info")]);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "the guest still runs after a summary run\nstderr:\n{stderr}"
    );
    let counts_kernel32 = stderr.lines().any(|line| {
        line.contains("delay import resolution complete")
            && line.contains("dll=\"kernel32.dll\"")
            && line.contains("resolved=2")
    });
    let counts_delay_lib = stderr.lines().any(|line| {
        line.contains("delay import resolution complete")
            && line.contains("dll=\"delay_lib.dll\"")
            && line.contains("unimplemented=1")
    });
    assert!(
        counts_kernel32 && counts_delay_lib,
        "the resolution summary counts every delay DLL by maturity:\n{stderr}"
    );
}

#[test]
fn delay_dlls_answer_their_pass_in_the_dev_event() {
    // The dev socket event names the delay pass too (issue #22): the run's
    // ImportsResolved event carries the delay directory's kernel32.dll
    // summary (resolved=2) and delay_lib.dll summary (unimplemented=1) with
    // `delay_load` set, and the ordinary kernel32.dll summary without it.
    let socket_dir = unique_temp_dir("delay-dev-event");
    let socket = socket_dir.join("dev.sock");
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("dev socket connection");
            receiver
                .into_stream()
                .filter_map(|event| event.ok())
                .collect::<Vec<_>>()
        }
    });
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("delay_imports"),
        &[],
        &[("RINE_DEV_SOCKET", socket.to_str().unwrap())],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "the guest still runs beside the dashboard capture"
    );
    wake_the_dev_socket_reader(&socket);
    let events = receiver.join().expect("the dev socket reader");
    let summaries = events
        .iter()
        .find_map(|event| match event {
            rine_channel::DevEvent::ImportsResolved { summaries, .. } => Some(summaries),
            _ => None,
        })
        .expect("an ImportsResolved event on the dev socket");
    let marks_the_delay_pass = summaries
        .iter()
        .any(|dll| dll.delay_load && dll.dll_name == "kernel32.dll" && dll.resolved == 2)
        && summaries
            .iter()
            .any(|dll| dll.delay_load && dll.dll_name == "delay_lib.dll" && dll.unimplemented == 1);
    let names_the_ordinary_kernel32 = summaries
        .iter()
        .any(|dll| !dll.delay_load && dll.dll_name.eq_ignore_ascii_case("kernel32.dll"));
    assert!(
        marks_the_delay_pass && names_the_ordinary_kernel32,
        "the dev event marks the delay DLLs, one summary per pass:\n{summaries:?}"
    );

    // The Imports tab lists one row per function (imports-tab.js): the delay
    // summaries carry their function entries beside the counts, the delay
    // kernel32.dll rows arrive by name and by ordinal number, and the
    // ordinal belongs to no ordinary summary.
    let lists_the_delay_functions = summaries.iter().any(|dll| {
        dll.delay_load
            && dll.dll_name == "kernel32.dll"
            && dll.imports.iter().any(|entry| {
                entry.name == "GetCurrentProcessId"
                    && matches!(entry.kind, rine_channel::ImportResolutionKind::Implemented)
            })
            && dll.imports.iter().any(|entry| {
                entry.name == "#61"
                    && matches!(entry.kind, rine_channel::ImportResolutionKind::Implemented)
            })
    }) && summaries.iter().any(|dll| {
        dll.delay_load
            && dll.dll_name == "delay_lib.dll"
            && dll.imports.iter().any(|entry| {
                entry.name == "delay_answer"
                    && matches!(
                        entry.kind,
                        rine_channel::ImportResolutionKind::Unimplemented
                    )
            })
    }) && !summaries
        .iter()
        .any(|dll| !dll.delay_load && dll.imports.iter().any(|entry| entry.name == "#61"));
    assert!(
        lists_the_delay_functions,
        "the dev event names each delay-loaded function, for the Imports tab:\n{summaries:?}"
    );
}

#[test]
fn guest_exits_answer_in_the_dev_exit_events() {
    // The Threads tab pins the main thread row shut through the dev exit
    // events: the synthetic ThreadCreated row closes with a ThreadExited
    // carrying the guest's own code, and the run ends with one
    // ProcessExited carrying that same code — never the dashboard's
    // placeholder for a connection that died mid-run.
    let socket_dir = unique_temp_dir("exit-dev-events");
    let socket = socket_dir.join("dev.sock");
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("dev socket connection");
            receiver
                .into_stream()
                .filter_map(|event| event.ok())
                .collect::<Vec<_>>()
        }
    });
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture("exit_three"),
        &[],
        &[("RINE_DEV_SOCKET", socket.to_str().unwrap())],
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "the guest still exits with its own code"
    );
    wake_the_dev_socket_reader(&socket);
    let events = receiver.join().expect("the dev socket reader");

    let main_thread = events
        .iter()
        .find_map(|event| match event {
            rine_channel::DevEvent::ThreadCreated {
                handle: -2,
                thread_id,
                ..
            } => Some(*thread_id),
            _ => None,
        })
        .expect("a synthetic main-thread row on the dev socket");
    let thread_exits: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            rine_channel::DevEvent::ThreadExited {
                thread_id,
                exit_code,
            } if *thread_id == main_thread => Some(*exit_code),
            _ => None,
        })
        .collect();
    assert_eq!(
        thread_exits,
        vec![3],
        "the main thread row closes exactly once with the guest's code:\n{events:?}"
    );

    let closed_at = events
        .iter()
        .position(|event| matches!(event, rine_channel::DevEvent::ProcessExited { .. }))
        .expect("one ProcessExited closes the run");
    let exited_at = events
        .iter()
        .rposition(|event| {
            matches!(event, rine_channel::DevEvent::ThreadExited { thread_id, .. } if *thread_id == main_thread)
        })
        .expect("the main thread's ThreadExited event");
    assert!(
        exited_at < closed_at,
        "the main thread row closes before the run does:\n{events:?}"
    );
    assert_eq!(
        events.iter().rev().find_map(|event| match event {
            rine_channel::DevEvent::ProcessExited { exit_code } => Some(*exit_code),
            _ => None,
        }),
        Some(3),
        "the ProcessExited event carries the guest's code"
    );
}

#[test]
fn load_library_exw() {
    // The mapped DLL's DllMain would print `loader_mapped_dll dllmain:
    // ran`; its absence from this expected stdout is what proves rine
    // mapped the DLL without running DllMain.
    assert_run(
        "load_library_exw",
        0,
        "map_and_call: ok\n\
         unknown_dll: ok\n\
         map_same_dll_twice: ok",
    );
}

#[test]
fn load_library() {
    // The trace lines interleave as the loader works. dll_add's attach
    // notification arrives as dll_caller's dependency, and dll_caller's own
    // attach lands before the guest's first call through the chain. The
    // failing loads print nothing: a DLL whose imports cannot resolve never
    // reaches its DllMain.
    assert_run(
        "load_library",
        0,
        "loader_mapped_dll dllmain: ran\n\
         loader_zero_dll dllmain: ran\n\
         chain_and_attach: ok\n\
         two_loads_one_handle: ok\n\
         missing_dependency_dll: ok\n\
         missing_procedure_dll: ok",
    );
}

#[test]
fn get_module_handle_exw() {
    // GetModuleHandleExW answers the module an address belongs to: the
    // guest's own callback lands in the main image, an export address of a
    // mapped DLL and of an implemented DLL land in theirs, and the handles
    // compared across address, name, and NULL queries are one per module.
    // Nothing prints from the loader: the fixture's loads stay
    // `DONT_RESOLVE_DLL_REFERENCES`, and no query maps or attaches a file.
    assert_run(
        "get_module_handle_exw",
        0,
        "from_address_main_image: ok\n\
         from_address_mapped_dll: ok\n\
         from_address_implemented_dll_export: ok\n\
         from_address_unowned: ok\n\
         flags_answer_queries: ok",
    );
}

#[test]
fn free_library() {
    // FreeLibrary drops the load references a module's handle counts; at
    // the last one the DLL's detach notification runs, and the record and
    // its mapping leave the process. Lookups by name, address, and export
    // stop answering the freed module, and a fresh load maps the file
    // again and attaches again. dll_freed's notification lines — three
    // attach/detach pairs — are unbuffered writes, so they lead the
    // guest's buffered stdout.
    assert_run(
        "free_library",
        0,
        "free_lib dllmain: attach ran\n\
         free_lib dllmain: detach ran\n\
         free_lib dllmain: attach ran\n\
         free_lib dllmain: detach ran\n\
         free_lib dllmain: attach ran\n\
         free_lib dllmain: detach ran\n\
         outstanding_references_keep_module: ok\n\
         reload_reruns_attach: ok\n\
         invalid_handle_keeps_live_module: ok\n\
         over_free_clean_failure: ok",
    );
}

#[test]
fn get_proc_address_forwarded() {
    // The hand-built dll_forward.dll forwards by name. A forward to the
    // mapped dll_add answers dll_add's own export address, and the guest
    // calls through it. The chain lands on that same address through two
    // forwarders. The kernel32 forward answers from the DLL registry, and
    // the guest calls that answer through: the registry lookup is what
    // distinguishes the export's maturity, reporting it on its own log
    // line. A broken chain and a forwarding loop both answer 0 with
    // ERROR_PROC_NOT_FOUND, never a stub address.
    assert_run(
        "get_proc_address_forwarded",
        0,
        "forward_to_mapped_dll: ok\n\
         forward_chain: ok\n\
         forward_to_plugin: ok\n\
         forward_broken: ok\n\
         forward_loop: ok",
    );
}

#[test]
fn ordinal_imports() {
    // The exe links against a hand-built import library carrying an import
    // lookup table entry with the high bit set: the entry names an ordinal
    // number, kernel32!GetCurrentProcessId's ordinal 61, and the loader
    // reads the number rather than a name. `GetProcAddress` answers the
    // same number as a MAKEINTRESOURCE argument on an implemented plugin
    // and on a mapped DLL, and an ordinal neither module's export table
    // carries answers 0 with ERROR_PROC_NOT_FOUND, never a stub address.
    assert_run(
        "ordinal_imports",
        0,
        "import_by_ordinal: ok\n\
         by_ordinal_plugin: ok\n\
         by_ordinal_mapped: ok",
    );
}

#[test]
fn module_handles() {
    // A `disk_kernel32 dllmain: ran` line would say the kernel32.dll beside
    // the exe was read: the plugin registry wins that load, so no line from
    // the disk file appears. dll_add's and dll_caller's attach lines are
    // unbuffered writes from the loader, so they lead the guest's buffered
    // stdout: they belong to the test that loads dll_caller, proving a
    // file-backed DLL still answers by name once mapped.
    assert_run(
        "module_handles",
        0,
        "loader_mapped_dll dllmain: ran\n\
         loader_zero_dll dllmain: ran\n\
         plugin_beats_disk: ok\n\
         get_module_handle_by_name: ok\n\
         get_module_handle_no_load_side_effect: ok\n\
         get_module_handle_main_image: ok",
    );
}
