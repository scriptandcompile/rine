//! The session-side state provider (issue #72, roadmap R8a) now lives
//! beside the dev bridge, so every runtime owning a dev socket answers
//! query frames from its own rows (issue #73, roadmap R8b) — region-map
//! rows and handle-table rows (issue #74, roadmap R8c). This module
//! keeps the names the session code reaches for.

pub(crate) use rine_dev_bridge::{
    SnapshotObserver, children_answer, emit_snapshot_at_exit, fold_relayed_event,
    gdi_objects_answer, handle_table_answer, region_map_answer, teb_peb_answer, threads_answer,
    tls_slots_answer, track_alloc, track_fake_blocks, windows_answer,
};
