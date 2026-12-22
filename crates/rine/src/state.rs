//! The session-side state provider (issue #72, roadmap R8a) now lives
//! beside the dev bridge, so every runtime owning a dev socket answers
//! region-map query frames from its own rows (issue #73, roadmap R8b).
//! This module keeps the names the session code reaches for.

pub(crate) use rine_dev_bridge::{
    SnapshotObserver, emit_snapshot_at_exit, fold_relayed_event, region_map_answer, track_alloc,
};
