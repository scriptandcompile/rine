//! The one typed entry point a driver calls: a `GuestSession` holds the run
//! inputs the CLI spells as flags and env, and `GuestSession::run` loads
//! that guest and hands it the process.
//!
//! Issue #66 (roadmap R7b): the binary's run command builds a session and
//! runs it, so the process-seam integration suite exercises the embedded
//! engine unchanged. A session's inputs are plain data: the guest path, the
//! guest's own args, the config (a config-file path or a typed
//! [`AppConfig`](rine_types::config::AppConfig)), the guest-env injections,
//! and the run record's destination. The env spellings stay the CLI's, and
//! the session's own inputs win over them.
//!
//! A session whose config arrives as either input opts the run into the
//! hermetic-runs contract (GLOSSARY: hermetic run): the named config is the
//! whole AppConfig, the per-app `config.toml` is never read for the run
//! (issue #49), its registry store lives in memory, and the app state
//! directory sees no writes (issue #50).
//!
//! Issue #67 (roadmap R7c) adds the dev sink: a driver registers a callback
//! on the event-sink seam with `with_dev_event_sink`, and the session
//! installs the global dev hooks to reach it, so an embedded consumer sees
//! what the dashboard sees — with no dev socket in the picture, and beside
//! the socket whenever the environment spells one. Issue #69 (roadmap R7e)
//! completes the x86 leg: an embedded x86 session keeps its dispatch to the
//! helper runtime. Beside the callback the session owns a private dev
//! socket, hands it to the helper as the rine-dev dashboard socket is
//! handed today, and forwards the helper's rows into the callback. The
//! guest's exit code and the helper's run record land at the session's
//! seams as always.
//!
//! Running the session diverges into the guest: entry-onward, the guest's
//! own exit ends the process with the guest's exit code through the exit
//! seam. Config, architecture-probe, PE-parse and import-resolution failures
//! come back as typed errors before any process exits. Until roadmap R10
//! moves the registries per-session, one process runs one guest: the
//! registries a run stages are process-wide, so a process that ran a guest
//! rejects a second run attempt by name.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

#[cfg(feature = "dev")]
use rine_dev_bridge::{imports_resolved_event, pe_loaded_event};
use rine_dlls::DllRegistry;
use rine_runtime_core::loader::{entry, memory::LoadedImage, resolver};
use rine_runtime_core::loader::{entry::EntryError, memory::LoaderError, resolver::ResolverError};
use rine_runtime_core::pe::parser::{ParsedPe, PeError};
use rine_types::config::{AppConfig, ConfigError};
use rine_types::run_record::{self, Destination};
use rine_types::session_state::SessionState;
use tracing::info;

use crate::config::manager::ConfigManager;
use crate::pe::probe::{PeArchitecture, ProbeError, detect_architecture};
use crate::subsys;

/// Conditionally emits a dev event. Compiles to nothing without the `dev`
/// feature. Defined before the session body: the macro expands in sequence.
macro_rules! dev_emit {
    ($bridge:expr, $event:expr) => {
        #[cfg(feature = "dev")]
        if let Some(bridge) = $bridge.as_ref() {
            bridge.send(&$event);
        }
    };
}

/// How a session's config arrives. Both inputs opt the run into the
/// hermetic-runs contract: the named config is the whole AppConfig, and the
/// per-app `config.toml` is never consulted for the run (issue #49).
#[derive(Clone, Debug)]
pub enum ConfigInput {
    /// A config-file path, the CLI's `--config <path>` spelling. The file
    /// arrives whole; the run never re-consults it (issue #49).
    File(PathBuf),

    /// A typed AppConfig the driver assembled. The launcher materializes it
    /// where the published config-file seams (the drive mappings, issue #51,
    /// and the clock epoch, issue #52) and the x86 helper can read it like
    /// any other run's config file, while the run record names no config
    /// file: its digest covers the typed config's canonical bytes.
    Typed(Box<AppConfig>),
}

/// One guest run, assembled from run inputs. This is the GLOSSARY's session
/// object: one session per process until roadmap R10 moves the registries
/// inside it.
pub struct GuestSession {
    guest_path: PathBuf,
    guest_args: Vec<String>,
    config: Option<ConfigInput>,
    injected_env: Vec<(String, String)>,
    /// The names of the host variables the session lets into the guest's
    /// environment view (issue #68, roadmap R7d). An empty list keeps
    /// today's behavior: the guest reads only the seeded Windows variables
    /// and the injections, and every host variable the launcher set hides
    /// from it. A non-empty list is what the environment runtime consults
    /// when it seeds the guest store.
    host_env_allowlist: Vec<String>,
    record_destination: Option<Destination>,
    /// The state bundle this session owns for its run (issue #87, roadmap
    /// R10b): the run's kernel handle space and TLS slot index space. The
    /// run installs it beside its claim on the process, and every runtime
    /// image — the host binary and each dlopen'd provider image — reaches
    /// it through the host's `rine_session_state_acquire` accessor, so a
    /// second attempt in one process answers fresh handles and TLS indices
    /// rather than a process static the first attempt left behind.
    session_state: Arc<SessionState>,
    /// The in-process dev sink the driver registered (issue #67, roadmap
    /// R7c). Debug names only whether a sink is registered, not which
    /// one: what a sink does with the events is the driver's business,
    /// not the run's.
    #[cfg(feature = "dev")]
    dev_sink: Option<Arc<dyn rine_dev_bridge::DevEventSink>>,
}

impl Drop for GuestSession {
    fn drop(&mut self) {
        // A session that ends without running, or a run that returned
        // before the guest's entry, clears its install slot: no image
        // resolves a bundle behind a freed one. A run that diverged into
        // the guest ends at the exit seam, where the process's address
        // space retires the bundle with everything else.
        rine_types::session_state::uninstall_session_state_if(&self.session_state);
    }
}

impl std::fmt::Debug for GuestSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut fields = f.debug_struct("GuestSession");
        fields
            .field("guest_path", &self.guest_path)
            .field("guest_args", &self.guest_args)
            .field("config", &self.config)
            .field("injected_env", &self.injected_env)
            .field("host_env_allowlist", &self.host_env_allowlist)
            .field("record_destination", &self.record_destination)
            .field(
                "session_state_installed",
                &rine_types::session_state::session_state_is_installed(&self.session_state),
            );
        #[cfg(feature = "dev")]
        fields.field("dev_sink", &self.dev_sink.is_some());
        fields.finish()
    }
}

impl GuestSession {
    /// Start the session for the guest at `guest_path`.
    pub fn new(guest_path: impl Into<PathBuf>) -> Self {
        Self {
            guest_path: guest_path.into(),
            guest_args: Vec::new(),
            config: None,
            injected_env: Vec::new(),
            host_env_allowlist: Vec::new(),
            record_destination: None,
            session_state: Arc::new(SessionState::new()),
            #[cfg(feature = "dev")]
            dev_sink: None,
        }
    }

    /// The arguments to hand the guest, as the CLI's trailing `EXE_ARGS`.
    pub fn with_guest_args(mut self, args: impl IntoIterator<Item = String>) -> Self {
        self.guest_args = args.into_iter().collect();
        self
    }

    /// Take the run's whole AppConfig from this config file, the CLI's
    /// `--config <path>` spelling, and opt the run into the hermetic-runs
    /// contract (issue #49). A later config input wins over this one.
    pub fn with_config_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.config = Some(ConfigInput::File(path.into()));
        self
    }

    /// Take the run's whole AppConfig from a typed config, opting the run
    /// into the same hermetic lane (issue #50). A later config input wins
    /// over this one.
    pub fn with_config(mut self, config: AppConfig) -> Self {
        self.config = Some(ConfigInput::Typed(Box::new(config)));
        self
    }

    /// Inject one environment variable into the guest's run, the way a
    /// config file's `[environment]` section spells injections. An
    /// injection lands after the config section's values, so the driver's
    /// input wins over the config's value of the same name. The injected
    /// entry answers the guest's environment APIs (issue #68, roadmap
    /// R7d): the cached `GetEnvironmentStringsW` block and the
    /// `GetEnvironmentVariable` lane both carry it, and a
    /// `SetEnvironmentVariable` from the guest can still delete it.
    pub fn with_injected_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.injected_env.push((key.into(), value.into()));
        self
    }

    /// Names the host variables that cross into the guest's environment
    /// view (issue #68, roadmap R7d). The launcher keeps every variable it
    /// needs to resolve providers and load the guest, and the guest's
    /// environment APIs hide the host variables this list leaves out. The
    /// list filters the guest's view, never the launcher's environment.
    /// A session that spells no environment control keeps today's
    /// environment: the guest reads the store's seeded Windows variables
    /// and the injections. A later spelling extends the list, and the
    /// injection wins a name the list also names.
    pub fn with_host_env_allowlist(
        mut self,
        names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.host_env_allowlist.extend(
            names
                .into_iter()
                .map(Into::into)
                .filter(|name: &String| !name.is_empty()),
        );
        self
    }

    /// Where to write the run record, as data rather than as the CLI's
    /// `RINE_RUN_RECORD` spelling. A hermetic session run refuses a run with
    /// no destination input, the same diagnostic a CLI run prints.
    pub fn with_run_record_destination(mut self, destination: Destination) -> Self {
        self.record_destination = Some(destination);
        self
    }

    /// Give the run the GLOSSARY's event-sink callback (issue #67,
    /// roadmap R7c): every dev event the run streams — the dashboard's
    /// rows, the recording wrapper's `ApiCall` rows, fault records, the
    /// thread lifecycle — arrives at `sink`, and the session installs the
    /// global dev hook so the run's `dev_notify!` traffic and every
    /// dlopen'd DLL plugin reach it too. No dev socket is asked for. A
    /// `RINE_DEV_SOCKET` in the environment adds its dashboard sink
    /// beside this one, so a driver registering both gets each event on
    /// both. An embedded x86 session keeps its dispatch to the helper
    /// runtime. Beside the callback it owns a private dev socket, hands
    /// that socket to the helper as the rine-dev dashboard socket is
    /// handed today, and forwards the helper's rows — `ConfigLoaded`,
    /// `ImportsResolved`, `ApiCall` — into `sink` (issue #69, roadmap
    /// R7e). Requires the `dev` feature.
    #[cfg(feature = "dev")]
    pub fn with_dev_event_sink(
        mut self,
        sink: impl rine_dev_bridge::DevEventSink + 'static,
    ) -> Self {
        self.dev_sink = Some(Arc::new(sink));
        self
    }

    /// Answer the region map query (issue #72, roadmap R8a) from the
    /// session's state provider. The request names its own row budget: a
    /// row names a live region's base address, its size, and the source
    /// that mapped it. Rows order by base address and cap at that budget.
    /// The answer names its format version and the cap it obeyed. Guest
    /// memory bytes never ride it. Call it from a driver thread while the
    /// run is in flight: the provider store folds the run's alloc/free
    /// traffic as it happens, into the rows this session owns (issue #90,
    /// roadmap R10c). Requires the `dev` feature.
    #[cfg(feature = "dev")]
    pub fn query_region_map(
        &self,
        query: rine_channel::StateQuery,
    ) -> rine_channel::RegionMapAnswer {
        match query {
            rine_channel::StateQuery::RegionMap { max_rows } => {
                crate::state::region_map_answer(&self.session_state, max_rows)
            }
            rine_channel::StateQuery::HandleTable { .. } => {
                panic!(
                    "the region-map method answers no handle-table query: ask query_handle_table"
                )
            }
            rine_channel::StateQuery::Threads { .. }
            | rine_channel::StateQuery::Children { .. }
            | rine_channel::StateQuery::TlsSlots { .. }
            | rine_channel::StateQuery::TebPeb { .. }
            | rine_channel::StateQuery::Windows { .. }
            | rine_channel::StateQuery::GdiObjects { .. } => {
                panic!(
                    "the region-map method does not answer thread, child, TLS-slot, fake-block, \
                     window or GDI-object queries: call query_threads, query_children, \
                     query_tls_slots, query_teb_peb, query_windows or query_gdi_objects"
                )
            }
        }
    }

    /// Answer the handle-table query (issue #74, roadmap R8c) from the
    /// session's state provider: every live handle with the kind the
    /// handle traffic spelled and the detail it carries. The request
    /// names its own row budget; rows order by handle value and cap at
    /// that budget. The answer names its format version and the cap it
    /// obeyed. The fold drops a handle the moment the run closes it, so
    /// a query issued after a `CloseHandle` answers without the handle.
    /// Call it from a driver thread while the run is in flight: the
    /// provider store folds the run's handle traffic as it happens, into
    /// the rows this session owns (issue #90, roadmap R10c). Requires the
    /// `dev` feature.
    #[cfg(feature = "dev")]
    pub fn query_handle_table(
        &self,
        query: rine_channel::StateQuery,
    ) -> rine_channel::HandleTableAnswer {
        match query {
            rine_channel::StateQuery::RegionMap { .. } => {
                panic!("the handle-table method answers no region-map query: ask query_region_map")
            }
            rine_channel::StateQuery::HandleTable { max_rows } => {
                crate::state::handle_table_answer(&self.session_state, max_rows)
            }
            rine_channel::StateQuery::Threads { .. }
            | rine_channel::StateQuery::Children { .. }
            | rine_channel::StateQuery::TlsSlots { .. }
            | rine_channel::StateQuery::TebPeb { .. }
            | rine_channel::StateQuery::Windows { .. }
            | rine_channel::StateQuery::GdiObjects { .. } => {
                panic!(
                    "the handle-table method does not answer thread, child, TLS-slot, fake-block, \
                     window or GDI-object queries: call query_threads, query_children, \
                     query_tls_slots, query_teb_peb, query_windows or query_gdi_objects"
                )
            }
        }
    }

    /// Answer the threads query (issue #75, roadmap R8d) from the
    /// session's state provider: every thread the run made, with the id
    /// the thread answers `GetCurrentThreadId` with and the `ApiCall`
    /// rows stamp beside their rows, the handle its creation inserted,
    /// its entry point, and — once the thread has exited — the exit code
    /// its thread-exited traffic named. The request names its own row
    /// budget; rows order by thread id and cap at that budget. The answer
    /// names its format version and the cap it obeyed. Call it from a
    /// driver thread while the run is in flight: the provider store folds
    /// the run's thread traffic as it happens, into the rows this session
    /// owns (issue #90, roadmap R10c). Requires the `dev`
    /// feature.
    #[cfg(feature = "dev")]
    pub fn query_threads(&self, query: rine_channel::StateQuery) -> rine_channel::ThreadsAnswer {
        match query {
            rine_channel::StateQuery::Threads { max_rows } => {
                crate::state::threads_answer(&self.session_state, max_rows)
            }
            _ => panic!(
                "the threads method answers no region-map, handle-table or child query: \
                 ask query_region_map, query_handle_table or query_children"
            ),
        }
    }

    /// Answer the children query (issue #75, roadmap R8d) from the
    /// session's state provider: every live child handle of a process the
    /// run `CreateProcess`ed, with the host pid the handle traffic spelled
    /// in the detail and the handle itself, and — once the child has an
    /// exit code, named by `reap_child`'s traffic — that code stamped on
    /// the row. The request names its own row budget; rows order by
    /// handle value and cap at that budget. The answer names its format
    /// version and the cap it obeyed. Call it from a driver thread while
    /// the run is in flight: the provider store folds the run's
    /// `CreateProcess` handle traffic as it happens, into the rows this
    /// session owns (issue #90, roadmap R10c).
    /// Requires the `dev` feature.
    #[cfg(feature = "dev")]
    pub fn query_children(&self, query: rine_channel::StateQuery) -> rine_channel::ChildrenAnswer {
        match query {
            rine_channel::StateQuery::Children { max_rows } => {
                crate::state::children_answer(&self.session_state, max_rows)
            }
            _ => panic!(
                "the children method answers no region-map, handle-table or thread query: \
                 ask query_region_map, query_handle_table or query_threads"
            ),
        }
    }

    /// Answer the TLS slots query (issue #77, roadmap R8f) from the
    /// session's state provider: every live TLS slot index the run's
    /// `TlsAlloc` traffic allocated and its `TlsFree` traffic has not
    /// released. The request names its own row budget; rows order by index
    /// and cap at that budget. The answer names its format version and the
    /// cap it obeyed. Call it from a driver thread while the run is in
    /// flight: the provider store folds the run's TLS traffic as it
    /// happens, into the rows this session owns (issue #90, roadmap
    /// R10c). Requires the `dev` feature.
    #[cfg(feature = "dev")]
    pub fn query_tls_slots(&self, query: rine_channel::StateQuery) -> rine_channel::TlsSlotsAnswer {
        match query {
            rine_channel::StateQuery::TlsSlots { max_rows } => {
                crate::state::tls_slots_answer(&self.session_state, max_rows)
            }
            _ => panic!(
                "the TLS-slots method answers no region-map, handle-table, thread or child \
                 query: ask query_region_map, query_handle_table, query_threads or query_children"
            ),
        }
    }

    /// Answer the fake TEB/PEB query (issue #77, roadmap R8f) from the
    /// session's state provider: the scalars of the run's fake thread
    /// block and of the block its self-pointer points at, as the runtime's
    /// threading layer installed them — the bases a guest's segment-based
    /// reads land on. A scalar answers once the threading layer
    /// installed its block; before that install the answer names
    /// nothing. The query's own scalar answer names no row
    /// budget, and guest memory bytes never ride the answer. Call it from
    /// a driver thread while the run is in flight. Requires the `dev`
    /// feature.
    #[cfg(feature = "dev")]
    pub fn query_teb_peb(&self, query: rine_channel::StateQuery) -> rine_channel::TebPebAnswer {
        match query {
            rine_channel::StateQuery::TebPeb {} => {
                crate::state::teb_peb_answer(&self.session_state)
            }
            _ => panic!(
                "the fake TEB/PEB method answers no row-budgeted query: \
                 ask query_region_map, query_handle_table, query_threads, query_children or query_tls_slots"
            ),
        }
    }

    /// Answer the windows query (issue #79, roadmap R8h) from the
    /// session's state provider: every live window the run created, with
    /// the class and title its window-handle traffic spelled beside its
    /// HWND, and the parent or owner link that traffic spelled beside them.
    /// The request names its own row budget; rows order by HWND value and
    /// cap at that budget. The answer names its format version and the cap
    /// it obeyed. The fold drops a window the moment the run destroys it,
    /// so a query issued after a `DestroyWindow` answers without it. Call
    /// it from a driver thread while the run is in flight: the provider
    /// store folds the run's window traffic as it happens, into the rows
    /// this session owns (issue #90, roadmap R10c).
    /// Requires the `dev` feature.
    #[cfg(feature = "dev")]
    pub fn query_windows(&self, query: rine_channel::StateQuery) -> rine_channel::WindowsAnswer {
        match query {
            rine_channel::StateQuery::Windows { max_rows } => {
                crate::state::windows_answer(&self.session_state, max_rows)
            }
            _ => panic!(
                "the windows method answers no region-map, handle-table, thread, child, \
                 TLS-slot or fake-block query: ask query_region_map, query_handle_table, \
                 query_threads, query_children, query_tls_slots or query_teb_peb"
            ),
        }
    }

    /// Answer the GDI objects query (issue #79, roadmap R8h) from the
    /// session's state provider: every live GDI object the run created —
    /// bitmap, brush, pen, font or stock object — with the kind its GDI
    /// handle traffic spelled, beside the device context handle that
    /// selects it when one does. The request names its own row budget;
    /// rows order by handle value and cap at that budget. The answer names
    /// its format version and the cap it obeyed. The fold drops an object
    /// the moment the run deletes it, and a selection the moment the
    /// selecting device context closes, so the answer follows the run's
    /// `SelectObject` traffic. Call it from a driver thread while the run
    /// is in flight. Requires the `dev` feature.
    #[cfg(feature = "dev")]
    pub fn query_gdi_objects(
        &self,
        query: rine_channel::StateQuery,
    ) -> rine_channel::GdiObjectsAnswer {
        match query {
            rine_channel::StateQuery::GdiObjects { max_rows } => {
                crate::state::gdi_objects_answer(&self.session_state, max_rows)
            }
            _ => panic!(
                "the GDI objects method answers no region-map, handle-table, thread, child, \
                 TLS-slot or fake-block query: ask query_region_map, query_handle_table, \
                 query_threads, query_children, query_tls_slots or query_teb_peb"
            ),
        }
    }

    /// The run's inputs, for a driver that reads them back.
    pub fn guest_path(&self) -> &std::path::Path {
        &self.guest_path
    }

    /// Publishes the session's environment names on the store's two knobs
    /// (issue #68, roadmap R7d). The values already sit in this process's
    /// environment, and `injected_names` carries the config section's names
    /// plus the session's own injections. The helper runtime adds its config
    /// file's names beside these when an x86 run reaches it.
    fn publish_guest_env_names(&self, injected_names: impl IntoIterator<Item = impl Into<String>>) {
        environment_runtime::publish_guest_env_names(
            environment_runtime::GUEST_ENV_HOST_ALLOWLIST_ENV,
            self.host_env_allowlist.iter().cloned(),
        );
        environment_runtime::publish_guest_env_names(
            environment_runtime::GUEST_ENV_INJECTED_ENV,
            injected_names,
        );
    }

    /// Lands the session's injected entries in this process's environment
    /// (issue #68, roadmap R7d), the values the store reads back by name. An
    /// x86 run inherits these from the launcher into the helper runtime.
    fn stage_injected_env(&self) {
        for (key, value) in &self.injected_env {
            // SAFETY: rine is single-threaded at this point — before PE
            // entry, and before the helper runtime spawns.
            unsafe { std::env::set_var(key, value) };
        }
    }

    /// Load the guest and hand it the process: this call diverges. From the
    /// entry point on, the guest's own exit ends the process with the
    /// guest's exit code through the exit seam. A run that fails before
    /// entry — a missing config, an unreadable image, an import nothing
    /// resolves — comes back as a typed error here, before any process
    /// exits.
    ///
    /// The session validates its canonical environment at startup (issue
    /// #54) and arms its hang budget (issue #53) at its own exec seam. A
    /// process that ran a guest rejects a second attempt: the registries a
    /// run stages are process-wide until roadmap R10 moves them per-session.
    pub fn run(&self) -> Result<std::convert::Infallible, SessionError> {
        info!(exe = %self.guest_path.display(), "loading PE");

        // The canonical-environment manifest (issue #54) validates at
        // startup: a malformed or contradictory knob fails the run here,
        // before any state exists, with a diagnostic naming the offending
        // variable. A rejected knob stages nothing, so the process may
        // still attempt a run after fixing its environment.
        rine_types::canonical_env::canonical_environment_from_environment()
            .map_err(SessionError::CanonicalEnvironment)?;

        // Once a run has claimed the process, this process never loads a
        // second guest: the DLL registry and the run record's staging slot
        // still answer the wrong run. (Issue #89 moved the version globals
        // into the session's bundle, so they left this list of reasons.)
        if let Some(first_run) = Self::claim_or_reject(&self.guest_path) {
            return Err(SessionError::GuestAlreadyRan {
                guest: self.guest_path.clone(),
                first_run,
            });
        }

        // The run's state bundle goes in beside the claim (issue #87,
        // roadmap R10b): the kernel handle space and the TLS slot index
        // space answer from it, never a process static. A refused attempt
        // installs nothing, and the attempt that follows a rejected one
        // installs its own fresh bundle, so the second run sees fresh
        // handle values and TLS indices.
        rine_types::session_state::install_session_state(&self.session_state);

        // ── Dev channel setup ──────────────────────────────────────────
        // The channel takes both sink seams (issue #67): the socket the
        // CLI --dev bridge still spells as RINE_DEV_SOCKET, and the
        // in-process sink the driver registered on the session. Neither,
        // either, or both: with only the callback sink no socket is
        // opened, and the global dev hook the channel installs streams
        // the run's dev_notify! traffic — ApiCall rows, fault records,
        // thread lifecycle — into the callback as well.
        #[cfg(not(feature = "dev"))]
        let _dev_channel: Option<()> = None;
        #[cfg(feature = "dev")]
        let _dev_channel = rine_dev_bridge::DevBridge::init_from_env_with_observer_and_sink(
            "rine",
            crate::state::SnapshotObserver,
            self.dev_sink.clone(),
        );

        // Hand every DLL plugin the launcher's exit-code stage, so a plugin's
        // own `TerminateProcess` leaves the run through the staged run record
        // (issue #30). See `set_host_process_exit_hook`.
        rine_dlls::dynamic_provider::set_host_process_exit_hook(
            rine_common_kernel32::process::host_exit_code_stage,
        );

        // Route by PE machine type so users can keep using `rine <exe>`.
        let arch = detect_architecture(&self.guest_path).map_err(SessionError::Probe)?;
        info!(
            architecture = arch.machine_name(),
            "detected PE architecture"
        );
        if let PeArchitecture::X86 = arch {
            // x86 executables are executed by the helper runtime (`rine32`).
            // Emit a synthetic PE lifecycle event so the dashboard can show
            // progress instead of remaining in the initial waiting state.
            dev_emit!(
                _dev_channel,
                rine_channel::DevEvent::PeLoaded {
                    exe_path: self.guest_path.display().to_string(),
                    architecture: "32-bit (PE32 / x86) via rine32 dispatch".to_owned(),
                    image_base: 0,
                    image_size: 0,
                    entry_rva: 0,
                    relocation_delta: 0,
                    sections: Vec::new(),
                }
            );
            return self.dispatch_to_rine32(
                #[cfg(feature = "dev")]
                _dev_channel.as_ref(),
            );
        }
        if let PeArchitecture::Unsupported(machine) = arch {
            return Err(SessionError::UnsupportedMachine(machine));
        }

        // 0. Load the run's configuration. A config input — the CLI's
        // `--config <path>`, or the typed config a driver hands — supplies
        // the whole AppConfig, and the run never consults the per-app
        // config.toml (issue #49). A run whose config arrives that way is
        // hermetic (issue #50): it persists nothing under the state tree,
        // and one switch — the persistence policy below — carries that to
        // every state-reading seam. A plain run, with no config input,
        // reads the per-app file and lives off the state tree.
        let mgr = ConfigManager::new();
        let hermetic = self.config.is_some();
        let (app_config, identity_file, published_file) = match &self.config {
            Some(ConfigInput::File(path)) => {
                let app =
                    rine_types::config::load_config_file(path).map_err(SessionError::Config)?;
                (app, path.clone(), path.clone())
            }
            Some(ConfigInput::Typed(app)) => {
                // Materialize the typed config so the published file layer
                // and the x86 helper read a file (issue #51). The record
                // names no config file: identity hashes the typed config's
                // canonical bytes instead.
                let published = materialize_typed_config(app).map_err(SessionError::Config)?;
                ((**app).clone(), PathBuf::new(), published)
            }
            None => {
                let app = mgr.load(&self.guest_path).map_err(SessionError::Config)?;
                let path = mgr.config_path(&self.guest_path);
                (app, path.clone(), path)
            }
        };
        // Publish the file the run read, so the guest file layer maps a
        // drive letter with the same `[filesystem.drives]` and
        // `default_root` this launcher loaded (issue #51).
        // SAFETY: no thread reads the environment again before PE entry; see
        // `publish_config_file`.
        unsafe { rine_types::filesystem::publish_config_file(&published_file) };
        info!(
            version = %app_config.windows_version,
            config = %published_file.display(),
            "app config loaded"
        );

        // The spoofed Windows version lands in the run's session state
        // bundle (issue #89, roadmap R10b), beside the claim and bundle the
        // run just installed: every `GetVersionEx`, `RtlGetVersion` and
        // `GetVersion` the guest calls answers this config's version and no
        // other run's. It lands on the first line after the config, so the
        // loader steps and guest entry that follow all answer one spoof,
        // and the attempt that follows claims its own fresh bundle and
        // spoofs for its own config.
        subsys::version::init_version(app_config.windows_version);

        // A hermetic run (GLOSSARY: reads and persists no state tree) has no
        // app state directory to hold a fallback record, so it refuses one:
        // the record destination input must name the record's place, or the
        // session fails the run on that refusal, before any state exists
        // (issue #50). A plain run keeps the app state fallback.
        let record_destination = match (&self.record_destination, hermetic) {
            (Some(destination), _) => destination.clone(),
            (None, true) => {
                return Err(SessionError::NoRunRecordDestination);
            }
            (None, false) => Destination::File(
                mgr.app_dir(&self.guest_path)
                    .join(run_record::RECORD_FILE_NAME),
            ),
        };

        // Publish the runtime section's disposition before any slot is served:
        // a call into the registry's fallback stub obeys it, and the
        // synthesized fault a `raise` names walks the chain through kernel32's
        // dispatcher (issue #32, ADR-0001).
        rine_dlls::publish_stub_disposition_and_fault(
            app_config.runtime.stub_disposition,
            rine_common_kernel32::process::unimplemented_export_fault,
        );

        dev_emit!(
            _dev_channel,
            rine_channel::DevEvent::ConfigLoaded {
                config_path: published_file.display().to_string(),
                windows_version: app_config.windows_version.to_string(),
                environment_overrides: app_config
                    .environment
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            }
        );

        // Seed the app directory: the guest executable's directory, which the
        // kernel32 loader searches first when `LoadLibraryExW` names a DLL.
        // The launcher owns the guest path, so it publishes it where every
        // DLL image can read it (issue #15).
        if let Some(dir) = self.guest_path.parent() {
            let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
            set_var_if_absent("RINE_APP_DIRECTORY", &dir.to_string_lossy());
        }

        // Inject environment overrides from the config, then the driver's
        // injections on top: a session input wins over the config section.
        for (key, value) in &app_config.environment {
            // SAFETY: rine is single-threaded at this point (before PE entry).
            unsafe { std::env::set_var(key, value) };
        }
        self.stage_injected_env();

        // Make the environment the session built answer the guest's own
        // environment APIs (issue #68, roadmap R7d). The names land on
        // `environment-runtime` knobs the store reads when it seeds, so the
        // cached `GetEnvironmentStringsW` block and the
        // `GetEnvironmentVariable` lane carry the session's injected
        // entries and the host variables the session names. The values are
        // already in this process's environment; the knobs carry names. A
        // session that names no host variable publishes none, and the
        // store seeds the same Windows variables it seeded before this
        // lane.
        self.publish_guest_env_names(
            app_config
                .environment
                .keys()
                .chain(self.injected_env.iter().map(|(key, _)| key))
                .cloned(),
        );

        // The registry store's persistence policy is the one switch that says
        // whether this run touches the state tree (issue #50).
        let persistence = registry_runtime::PersistencePolicy::for_named_config(hermetic);
        registry_runtime::init_registry_for_app(
            &self.guest_path,
            app_config.windows_version,
            persistence,
        );
        registry_runtime::try_import_win_ini_for_app(&self.guest_path, persistence);

        // 1. Parse the PE file.
        let parsed = ParsedPe::load(&self.guest_path).map_err(SessionError::Pe)?;
        info!(
            format = ?parsed.format,
            entry_rva = format_args!("{:#x}", parsed.pe.entry),
            image_base = format_args!("{:#x}", parsed.pe.image_base),
            sections = parsed.pe.sections.len(),
            "PE parsed"
        );

        // Stage the run record at the parse, before import resolution can fail
        // the run: glibc's `on_exit` sees the exit code every path ends in, the
        // launcher's failure exit included. A guest that faults leaves by a
        // signal handler, which stamps the record before its `libc::_exit`.
        stage_run_provenance(
            &self.guest_path,
            arch,
            &parsed,
            record_destination,
            &app_config,
            &identity_file,
        );

        // 2. Load PE into memory (mmap sections, apply relocations).
        let image = LoadedImage::load(&parsed).map_err(SessionError::Loader)?;
        run_record::stage_mapped_image(run_record::LoadedRun {
            actual_base: image.base().to_string(),
            size: image.size() as u64,
            relocation_delta: image.relocation_delta(),
        });

        // Publish the main image's handle where the kernel32 plugin's loader
        // can read it: GetModuleHandle(NULL) answers the launcher's own
        // mapping, which the plugin never sees (issue #17). The loader always
        // owns the value, so it overwrites anything an outer shell left
        // behind.
        // SAFETY: still single-threaded before PE entry.
        unsafe { std::env::set_var("RINE_MAIN_IMAGE_BASE", image.base().as_usize().to_string()) };
        // ... and the mapped size beside it: `GetModuleHandleExW` answers an
        // address only when the launcher's base and this size both bound it
        // (issue #18).
        unsafe { std::env::set_var("RINE_MAIN_IMAGE_SIZE", image.size().to_string()) };
        // ... and the file it came from. A re-patch pass reads the import
        // directory and section records from that file, because the mapped
        // copy's import lookup table disappears once its slots bind (issue
        // #62).
        unsafe {
            std::env::set_var(
                "RINE_MAIN_IMAGE_PATH",
                self.guest_path.to_string_lossy().as_ref(),
            )
        };
        info!(
            base = format_args!("{}", image.base()),
            size = format_args!("{:#x}", image.size()),
            "image loaded"
        );

        dev_emit!(
            _dev_channel,
            pe_loaded_event(&self.guest_path, &parsed, &image)
        );

        dev_emit!(
            _dev_channel,
            rine_channel::DevEvent::MemoryAllocated {
                address: image.base().as_usize() as u64,
                size: image.size() as u64,
                source: "PE Image".to_owned(),
                // The launcher's own image row names no region record:
                // the kernel32 image's region table answers that one, and
                // the mapping here is the loader's, not the memory API's
                // (issue #78, roadmap R8g).
                region: None,
            }
        );
        #[cfg(feature = "dev")]
        crate::state::track_alloc(
            image.base().as_usize() as u64,
            image.size() as u64,
            "PE Image",
            None,
        );

        // 3. Resolve imports (write function pointers into the IAT).
        // Publish the run's config-file providers before any provider library
        // opens. Every provider `.so` opened afterwards installs them into its
        // own copy of the runtime, so the plugin's DLL registry answers a
        // guest's runtime `GetProcAddress` and `LoadLibrary` from the same
        // providers, and their per-export override entries, that the
        // launcher's loader bound into the import table (issue #59).
        rine_dlls::dynamic_provider::set_host_dll_providers(&app_config.dll);
        // Config-file providers for DLLs the built-ins may still supply
        // register first, so the built-ins win slots both carry; the
        // `search_order`-named providers register last and win every slot
        // (issue #57).
        let mut registry = DllRegistry::new_lazy();
        // The config file's `force_stub` list registers ahead of every
        // provider, so a forced DLL loads no provider and no built-in
        // implementation: its exports answer the fallback stub, and a call
        // into the slot obeys the disposition the config file's runtime
        // section names (issue #61).
        registry.apply_force_stub(&app_config.dll);
        registry.register_extending_config_providers(&app_config.dll);
        register_required_dynamic_providers(&mut registry, &parsed)?;
        registry.register_stacking_config_providers(&app_config.dll);
        emit_registry_metrics(&registry);
        let report = match resolver::resolve_imports(&image, &parsed.pe, parsed.format, &registry) {
            Ok(report) => report,
            Err(resolver::ResolverError::UnimplementedImports { imports, report }) => {
                emit_registry_metrics(&registry);
                dev_emit!(_dev_channel, imports_resolved_event(&report));
                return Err(SessionError::Resolver(
                    resolver::ResolverError::UnimplementedImports { imports, report },
                ));
            }
            Err(e) => return Err(SessionError::Resolver(e)),
        };
        info!(
            resolved = report.total_resolved,
            stubbed = report.total_stubbed,
            "imports resolved"
        );

        // The delay-import directory binds at this same load: rine parses it
        // itself and fills its IAT slots before entry, so the guest's first
        // call reads a function address, not a helper stub (issue #22). The
        // delay DLLs join the ordinary imports in the resolution summary.
        let delay_report =
            resolver::resolve_delay_imports(&image, &parsed.pe, parsed.format, &registry)
                .map_err(SessionError::Resolver)?;
        let mut report = report;
        report.merge(delay_report);

        dev_emit!(_dev_channel, imports_resolved_event(&report));
        emit_registry_metrics(&registry);

        // 4. Set final memory protections on PE sections.
        image.protect(&parsed.pe).map_err(SessionError::Loader)?;

        // 5aa. Initialize dialog policy from config.
        subsys::dialogs::init_policy(app_config.dialogs.clone(), app_config.windows_version);
        if let Some(policy) = subsys::dialogs::policy() {
            info!(
                theme = ?policy.theme,
                native_backend = ?policy.native_backend,
                windows_theme = ?policy.windows_theme,
                desktop = ?policy.desktop,
                "dialog policy initialized"
            );

            // SAFETY: still single-threaded before PE entry.
            set_var_if_absent(
                "RINE_DIALOG_THEME",
                subsys::dialogs::dialog_theme_env(policy.theme),
            );
            set_var_if_absent(
                "RINE_DIALOG_NATIVE_BACKEND",
                subsys::dialogs::native_backend_env(policy.native_backend),
            );
            set_var_if_absent(
                "RINE_DIALOG_EMULATED_THEME",
                subsys::dialogs::windows_theme_env(policy.windows_theme),
            );
        }

        // 5b. Set up fake Windows Thread Environment Block (TEB) so CRT code
        //     that reads segment-based TEB fields doesn't fault.
        unsafe { subsys::threading::init_teb_for_format(parsed.format) }?;

        // Emit a synthetic primary thread lifecycle for dashboards: even apps
        // that never call CreateThread execute on an implicit main thread.
        let main_tid = current_thread_id();
        let main_entry = image.base().as_usize() as u64 + parsed.pe.entry as u64;
        rine_types::dev_notify!(on_thread_created(-2, main_tid, main_entry));

        // 6. Execute the PE entry point. The run's hang budget (issue #53)
        // arms at this exec seam: a guest still holding the entry point when
        // the budget expires leaves by the launcher's failure exit — stop
        // report plus failure code — and the exit seam the staged record rode
        // already writes that stop to the record. An absent budget leaves the
        // run unbounded, today's behavior; the budget owns the run only
        // until entry returns.
        let hang_budget =
            rine_types::hang_budget::HangBudget::arm(app_config.runtime.hang_budget_secs, |secs| {
                eprintln!("{}", rine_types::hang_budget::stop_diagnostic(secs));
                std::process::exit(rine_types::hang_budget::LAUNCHER_FAILURE_EXIT_CODE);
            });
        let exit_code = rine_common_kernel32::process::run_with_unhandled_exception_filter(|| {
            entry::execute(&image, &parsed)
        })?;
        // The entry point returned: the budget no longer owns the run. (The
        // paths that fail the run above drop the budget, and the drop stands
        // the watchdog down the same way.)
        if let Some(budget) = hang_budget {
            budget.cancel();
        }
        rine_types::dev_notify!(on_thread_exited(main_tid, exit_code as u32));

        // ProcessExited + shutdown are normally handled by ExitProcess
        // (via the DevHook).  This is a fallback for PEs that return from
        // their entry point instead of calling ExitProcess.
        #[cfg(feature = "dev")]
        if let Some(bridge) = _dev_channel.as_ref() {
            crate::state::emit_snapshot_at_exit(bridge);
            bridge.send(&rine_channel::DevEvent::ProcessExited { exit_code });
            bridge.shutdown();
        }

        std::process::exit(exit_code);
    }

    /// The first session run claims the process; a later attempt learns it is
    /// second, with the first run's guest path named back. Owner: this
    /// module's static below; roadmap R10 lifts the guard once the
    /// registries live inside the session.
    fn claim_or_reject(guest: &std::path::Path) -> Option<PathBuf> {
        let mut claimed = FIRST_SESSION_RUN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(first_run) = claimed.as_ref() {
            return Some(first_run.clone());
        }
        *claimed = Some(guest.to_path_buf());
        None
    }

    /// Route an x86 guest to the 32-bit helper runtime, handing it the same
    /// inputs the session holds: the guest's args, the config arriving as a
    /// file the helper reads whole (a typed config materialized for the
    /// run), and the record destination as data rather than as an env the
    /// launcher already set.
    fn dispatch_to_rine32(
        &self,
        #[cfg(feature = "dev")] dev_bridge: Option<&rine_dev_bridge::DevBridge>,
    ) -> Result<std::convert::Infallible, SessionError> {
        let window_host = match WindowHostSession::start() {
            Ok(session) => Some(session),
            Err(error) => {
                tracing::warn!(
                    "failed to start x86 window host; continuing without native host: {error}"
                );
                None
            }
        };

        // The helper inherits this process's environment, so the session's
        // inputs land here first: the injected entries' values, then the
        // names on the same `environment-runtime` knobs the store seeds
        // from (issue #68, roadmap R7d). The helper adds its config file's
        // `[environment]` names beside these.
        self.stage_injected_env();
        self.publish_guest_env_names(self.injected_env.iter().map(|(key, _)| key.clone()));

        let helper_path = match resolve_rine32_helper_path() {
            Some(path) => path,
            None => return Err(SessionError::Dispatch(DispatchError::HelperNotFound)),
        };
        let helper = helper_path.display().to_string();

        // Issue #69 (roadmap R7e): an embedded session that registered a
        // dev-event callback owns a private dev socket, hands it to the
        // helper as the rine-dev dashboard socket is handed today, and
        // forwards the helper's rows through the run's own fan-out — the
        // driver's callback, plus the dashboard socket whenever the
        // environment spells one, each event landing on every sink.
        // The CLI `--dev` lane keeps its own stream: with no callback
        // the session registers no socket and the helper reuses the
        // environment's dashboard socket, as always.
        #[cfg(feature = "dev")]
        let dev_relay = match (self.dev_sink.is_some(), dev_bridge.cloned()) {
            (true, Some(bridge)) => {
                let socket_path = std::env::temp_dir().join(format!(
                    "rine-session-{}-{}-dev.sock",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|elapsed| elapsed.as_nanos())
                        .unwrap_or_default(),
                ));
                // `DevReceiver::bind` blocks in its accept, so the receiver
                // lives on its thread beside the child: it forwards every
                // row the helper streams until the connection closes, then
                // ends. The channel answers the dispatch side, which would
                // join a relay parked in its accept beside a socket the
                // helper never connects to. The listener binds here, before
                // the thread and before the helper is handed the socket: a
                // busy host that delayed the listener past the helper's
                // connect budget left the helper streaming no events and
                // the relay parked forever (issue #94).
                let listener = rine_channel::DevReceiver::listen(&socket_path).ok();
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                let relay_path = socket_path.clone();
                // The rows the helper streams fold into this session's
                // store (issue #90, roadmap R10c): the relaying session
                // owns them, and the launcher's other rows answer beside
                // them in its typed queries.
                let provider_state = self.session_state.clone();
                let relay = std::thread::spawn(move || {
                    // A bind failure keeps the run, as always telemetry never
                    // sinks a run: the helper's sender retries its connect
                    // beside the socket, gives up, and the run streams no
                    // events beyond the launcher's in-process ones. The
                    // accept beat ends that give-up in a minute, not forever.
                    if let Some(listener) = listener
                        && let Ok(mut receiver) =
                            rine_channel::DevReceiver::from_listener(listener, &relay_path)
                    {
                        while let Ok(event) = receiver.recv() {
                            // Rows the helper streams fold into the
                            // session's state provider beside the
                            // sinks: the driver's region-map queries
                            // keep their live rows through the relay
                            // (issue #72), into the store this session
                            // owns (issue #90, roadmap R10c).
                            crate::state::fold_relayed_event(&provider_state, &event);
                            bridge.send(&event);
                        }
                    }
                    let _ = done_tx.send(());
                });
                Some((socket_path, relay, done_rx))
            }
            _ => None,
        };
        #[cfg(not(feature = "dev"))]
        let dev_relay: Option<(
            std::path::PathBuf,
            std::thread::JoinHandle<()>,
            std::sync::mpsc::Receiver<()>,
        )> = None;

        // The helper's `exe_args` is a trailing catch-all, so its own options
        // must precede the guest path (issue #49). The whole config arrives,
        // and with it the run's hang budget (issue #53): the helper arms the
        // budget at its own exec seam, so a wedged x86 guest stops with the
        // helper's failure exit long before the launcher's wait ends.
        let helper_config = match &self.config {
            Some(ConfigInput::File(path)) => Some(path.clone()),
            Some(ConfigInput::Typed(app)) => {
                Some(materialize_typed_config(app).map_err(SessionError::Config)?)
            }
            None => None,
        };

        let mut child = match spawn_rine32(
            &helper_path,
            &self.guest_path,
            &self.guest_args,
            helper_config.as_deref(),
            self.run_record_env_value(),
            dev_relay.as_ref().map(|(path, _, _)| path.as_path()),
            window_host
                .as_ref()
                .map(|session| (WINDOW_HOST_SOCKET_ENV, session.socket_path())),
        ) {
            Ok(child) => child,
            Err(source) => {
                if let Some(session) = window_host {
                    session.wait();
                }
                // No child will connect to the session's socket: unlink
                // it, and let the parked relay end with the process —
                // nothing else joins it, and the run is failing anyway.
                if let Some((socket_path, _relay, _done_rx)) = dev_relay {
                    let _ = std::fs::remove_file(socket_path);
                }
                return Err(SessionError::Dispatch(DispatchError::Spawn {
                    helper: helper.clone(),
                    source,
                }));
            }
        };

        // Without a relay, the x86 helper reuses the same dashboard
        // socket. Release the parent connection immediately so rine-dev
        // can accept the follow-up stream and surface ConfigLoaded/
        // ImportsResolved before the PE starts running. With a relay
        // the parent connection instead stays open: the relay ships the
        // helper's rows through it, one fan-out feeding every sink.
        #[cfg(feature = "dev")]
        if dev_relay.is_none()
            && let Some(bridge) = dev_bridge
        {
            bridge.shutdown();
        }

        let status = child.wait().map_err(|source| {
            SessionError::Dispatch(DispatchError::Spawn {
                helper: helper.clone(),
                source,
            })
        })?;

        if let Some(session) = window_host {
            session.wait();
        }

        // The helper closed its dev socket when it exited, so the relay
        // has already forwarded every row the helper streamed: the
        // embedded driver's callback sees them before this session ends
        // the process (issue #69, roadmap R7e). The wait is bounded: a
        // relay parked beside a connection the helper never made ends
        // with the process, never hiding the guest's exit code.
        if let Some((socket_path, relay, done_rx)) = dev_relay {
            if done_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_ok()
            {
                let _ = relay.join();
            } else {
                let _ = std::fs::remove_file(socket_path);
            }
            // The relay's rows reached the dashboard socket beside the
            // callback, so the parent connection can close now: that is
            // also how the dashboard sees the run's stream end.
            #[cfg(feature = "dev")]
            if let Some(bridge) = dev_bridge {
                bridge.shutdown();
            }
        }

        if status.success() {
            std::process::exit(0);
        }

        // Preserve the helper's exit semantics for x86 fixtures and real apps.
        // If the helper terminated via signal, fall back to a generic failure
        // code.
        std::process::exit(status.code().unwrap_or(1))
    }

    /// The session's record destination as the helper's env spelling, or the
    /// launcher's own value when no input routed one.
    fn run_record_env_value(&self) -> Option<std::ffi::OsString> {
        match &self.record_destination {
            Some(Destination::File(path)) => Some(path.as_os_str().to_os_string()),
            Some(Destination::Stdout) => Some(std::ffi::OsString::from("-")),
            None => std::env::var_os(run_record::DESTINATION_ENV),
        }
    }
}

// The process runs one guest: set once the first session run begins staging
// process-wide state. Roadmap R10 moves these registries per-session and
// lifts the guard; until then a second attempt answers with the named error.
//
// Owner: the embed session's run-claim guard (`claim_or_reject`). It names
// the first run's guest path rather than addressing a handle space, and it
// retires with the registries it guards: roadmap R10b lifts the
// `GuestAlreadyRan` refusal once the registries live inside the session
// (docs/singleton-inventory.md).
static FIRST_SESSION_RUN: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Write the session's typed config where the run's published seams and the
/// x86 helper can read it as a file. A typed input's record names no config
/// file; identity hashes the canonical bytes instead.
fn materialize_typed_config(config: &AppConfig) -> Result<PathBuf, ConfigError> {
    let path = std::env::temp_dir().join(format!("rine-typed-config-{}.toml", std::process::id()));
    let contents = toml::to_string_pretty(config).map_err(ConfigError::Serialize)?;
    std::fs::write(&path, contents).map_err(|e| ConfigError::Io(path.clone(), e))?;
    Ok(path)
}

/// The one error type every stage of a session run hands back. A failure
/// before the guest's entry comes back here; the run itself never returns.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("{0}")]
    Config(#[from] ConfigError),

    #[error("{0}")]
    CanonicalEnvironment(#[from] rine_types::canonical_env::CanonicalEnvironmentError),

    #[error("{}", run_record::no_destination_diagnostic())]
    NoRunRecordDestination,

    #[error("{0}")]
    Probe(#[from] ProbeError),

    #[error("unsupported PE machine type: 0x{0:04x}")]
    UnsupportedMachine(u16),

    #[error("{0}")]
    Dispatch(#[from] DispatchError),

    #[error("failed to determine runtime executable path: {0}")]
    CurrentExe(#[source] std::io::Error),

    #[error("dynamic provider not found at {path} ({lookup})")]
    DynamicProviderNotFound { path: PathBuf, lookup: &'static str },

    #[error("{0}")]
    Pe(#[from] PeError),

    #[error("{0}")]
    Loader(#[from] LoaderError),

    #[error("{0}")]
    Resolver(#[from] ResolverError),

    #[error("{0}")]
    Threading(#[from] crate::subsys::threading::ThreadingError),

    #[error("{0}")]
    Entry(#[from] EntryError),

    #[error(
        "this process already ran `{first_run}`, which ends the run: a rine process runs one \
         guest, so the attempt to run `{guest}` was rejected"
    )]
    GuestAlreadyRan {
        /// The guest the second attempt asked for.
        guest: PathBuf,
        /// The guest the process already ran.
        first_run: PathBuf,
    },
}

// ---------------------------------------------------------------------------
// The pipeline machinery: dynamic providers, dev-channel snapshots, provenance
// staging, and the x86 helper dispatch. Moved with the session run.
// ---------------------------------------------------------------------------

const DYNAMIC_PROVIDER_DIR_ENV: &str = "RINE_PLUGIN_DIR";
const MSVCRT_PROVIDER_DLL_NAMES: &[&str] = &[
    "msvcrt.dll",
    "api-ms-win-crt-runtime-l1-1-0.dll",
    "api-ms-win-crt-stdio-l1-1-0.dll",
    "api-ms-win-crt-math-l1-1-0.dll",
    "api-ms-win-crt-locale-l1-1-0.dll",
    "api-ms-win-crt-heap-l1-1-0.dll",
    "api-ms-win-crt-string-l1-1-0.dll",
    "api-ms-win-crt-convert-l1-1-0.dll",
    "api-ms-win-crt-environment-l1-1-0.dll",
    "api-ms-win-crt-time-l1-1-0.dll",
    "api-ms-win-crt-filesystem-l1-1-0.dll",
    "api-ms-win-crt-utility-l1-1-0.dll",
    "vcruntime140.dll",
];

pub(crate) struct DynamicProviderSpec {
    library_name: &'static str,
    dll_names: &'static [&'static str],
}

const DYNAMIC_PROVIDER_SPECS: &[DynamicProviderSpec] = &[
    DynamicProviderSpec {
        library_name: "librine64_kernel32.so",
        dll_names: &["kernel32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_msvcrt.so",
        dll_names: MSVCRT_PROVIDER_DLL_NAMES,
    },
    DynamicProviderSpec {
        library_name: "librine64_ntdll.so",
        dll_names: &["ntdll.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_advapi32.so",
        dll_names: &["advapi32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_gdi32.so",
        dll_names: &["gdi32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_comdlg32.so",
        dll_names: &["comdlg32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_shell32.so",
        dll_names: &["shell32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_user32.so",
        dll_names: &["user32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_ws2_32.so",
        dll_names: &["ws2_32.dll"],
    },
];

fn set_var_if_absent(key: &str, value: &str) {
    if std::env::var_os(key).is_none() {
        // SAFETY: invoked before PE entry while runtime is still single-threaded.
        unsafe { std::env::set_var(key, value) };
    }
}

fn current_thread_id() -> u32 {
    // Linux thread ID is the closest runtime identifier to Win32 thread ID.
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

fn resolve_dynamic_provider_path(library_name: &str) -> Result<PathBuf, SessionError> {
    let exe = std::env::current_exe().map_err(SessionError::CurrentExe)?;
    let runtime_dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));

    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();

    if let Some(dir) = std::env::var_os(DYNAMIC_PROVIDER_DIR_ENV) {
        candidates.push((
            PathBuf::from(dir).join(library_name),
            DYNAMIC_PROVIDER_DIR_ENV,
        ));
    }

    candidates.push((runtime_dir.join(library_name), "runtime directory"));
    candidates.push((
        runtime_dir
            .join("..")
            .join("platform")
            .join("x64")
            .join(library_name),
        "runtime platform directory",
    ));

    let mut missing_path = PathBuf::from(library_name);
    let mut missing_lookup = "runtime directory";
    for (path, lookup) in candidates {
        if path.is_file() {
            return Ok(path);
        }
        missing_path = path;
        missing_lookup = lookup;
    }

    Err(SessionError::DynamicProviderNotFound {
        path: missing_path,
        lookup: missing_lookup,
    })
}

fn register_required_dynamic_providers(
    registry: &mut DllRegistry,
    parsed: &ParsedPe,
) -> Result<(), SessionError> {
    for spec in DYNAMIC_PROVIDER_SPECS {
        let provider_required = parsed.pe.import_data.as_ref().is_some_and(|imports| {
            imports.import_data.iter().any(|entry| {
                spec.dll_names
                    .iter()
                    .any(|dll_name| entry.name.eq_ignore_ascii_case(dll_name))
            })
        });

        if provider_required {
            let provider_path = resolve_dynamic_provider_path(spec.library_name)?;
            registry.register_dynamic_provider_library(spec.dll_names, &provider_path);
        }
    }

    Ok(())
}

/// Stages the provenance this process will stamp: what build ran, what bytes
/// executed, and what configuration identity the run consumed. The loader has
/// not mapped yet; [`run_record::stage_mapped_image`] fills `loaded` in when
/// the map lands, and a run that fails before then keeps it null.
///
/// Owner: the launcher, in the process that loaded the guest image. The record
/// writes once, at the exit call that ends the run.
fn stage_run_provenance(
    exe_path: &std::path::Path,
    arch: PeArchitecture,
    parsed: &ParsedPe,
    destination: Destination,
    app_config: &AppConfig,
    config_file: &std::path::Path,
) {
    run_record::stage_run_record(
        run_record::RunRecord {
            rine: run_record::RineBuild {
                version: crate::build_identity::CRATE_VERSION.to_owned(),
                build_hash: crate::build_identity::BUILD_REVISION.to_owned(),
                host_triple: crate::build_identity::HOST_TRIPLE.to_owned(),
            },
            guest: run_record::GuestRun {
                path: exe_path.display().to_string(),
                // The digest covers the bytes the loader read, not a path: a
                // renamed guest is the same guest.
                sha256: run_record::sha256_hex(parsed.file_bytes()),
                machine: arch.machine_id().to_owned(),
            },
            // The identity names the file the run actually read: the
            // `--config` file when the flag named one (issue #49), and no
            // file when a typed config arrived as data.
            config: run_record::config_identity(config_file, app_config),
            loaded: None,
        },
        // Staging arms the exit seam, before import resolution can sink the
        // run into main's failure exit: every exit call from here writes.
        destination,
    );
}

fn emit_registry_metrics(registry: &DllRegistry) {
    let metrics = registry.metrics();
    rine_types::dev_notify!(on_dll_registry_metrics(
        rine_types::dev_hooks::DllRegistryMetricsTelemetry {
            registered_dlls: metrics.registered_dlls,
            loaded_dlls: metrics.loaded_dlls,
            name_lookups: metrics.name_lookups,
            ordinal_lookups: metrics.ordinal_lookups,
            lazy_loads: metrics.lazy_loads,
            cache_hits: metrics.cache_hits,
        }
    ));
}

// ---------------------------------------------------------------------------
// The x86 dispatch: the helper runtime reads the whole config for a 32-bit
// guest, so the session hands it the config as a file and the destination as
// data.
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error(
        "this executable is 32-bit, but the 32-bit support component (rine32) could not be started: {source}\n\
         The rine installation may be incomplete or damaged. Try reinstalling rine."
    )]
    Spawn {
        helper: String,
        source: std::io::Error,
    },

    #[error(
        "this executable is 32-bit, but the 32-bit support component (rine32) was not found.\n\
         The rine installation may be incomplete or damaged. Try reinstalling rine."
    )]
    HelperNotFound,
}

use crate::commands::window_host::{WINDOW_HOST_SOCKET_ENV, WindowHostSession};

fn resolve_rine32_helper_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RINE_RINE32_HELPER") {
        return Some(explicit.into());
    }

    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("rine32");
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    None
}

fn spawn_rine32(
    helper_path: &std::path::Path,
    exe_path: &std::path::Path,
    exe_args: &[String],
    config_file: Option<&std::path::Path>,
    run_record_destination: Option<std::ffi::OsString>,
    session_dev_socket: Option<&std::path::Path>,
    window_host_socket: Option<(&str, &std::path::Path)>,
) -> Result<std::process::Child, std::io::Error> {
    let mut command = std::process::Command::new(helper_path);
    // The helper's `exe_args` is a trailing catch-all, so its own options
    // must precede the guest path (issue #49). The whole config arrives,
    // and with it the run's hang budget (issue #53): the helper arms the
    // budget at its own exec seam, so a wedged x86 guest stops with the
    // helper's failure exit long before the launcher's wait ends.
    if let Some(path) = config_file {
        command.arg(format!("--config={}", path.display()));
    }
    command.arg(exe_path).args(exe_args);
    // The helper's dev socket: the session's own private socket when it
    // owns one (issue #69, roadmap R7e), and otherwise the dashboard
    // socket the environment spells — the CLI `--dev` lane, unchanged.
    let dev_socket = match session_dev_socket {
        Some(socket_path) => Some(socket_path.to_path_buf()),
        None => std::env::var_os("RINE_DEV_SOCKET").map(PathBuf::from),
    };
    if let Some(socket_path) = dev_socket {
        command.env("RINE_DEV_SOCKET", socket_path);
    }
    // The helper runtime writes the record of an x86 run under the same
    // schema (issue #13), so the lane's destination goes with the guest.
    if let Some(destination) = run_record_destination {
        command.env(run_record::DESTINATION_ENV, destination);
    }
    if let Some((key, value)) = window_host_socket {
        command.env(key, value);
    }
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_rine32_returns_error_for_missing_helper() {
        let helper = std::path::Path::new("/definitely/missing/rine32-helper-binary");
        let exe = std::path::Path::new("/tmp/fake-x86.exe");
        let args: Vec<String> = vec!["arg1".to_string()];

        let result = spawn_rine32(
            helper, exe, &args, /* config file: */ None,
            /* run record destination: */ None, /* session's own dev socket: */ None,
            /* window host socket: */ None,
        );
        assert!(result.is_err(), "missing helper should fail to spawn");
    }

    #[test]
    fn the_latest_config_input_wins() {
        // The builder keeps one config input, last spelling wins: a driver
        // that hands both inputs gets the file.
        let session = GuestSession::new("guest.exe")
            .with_config(AppConfig::default())
            .with_config_file("/lanes/config.toml");
        assert!(matches!(
            session.config,
            Some(ConfigInput::File(ref path)) if path == std::path::Path::new("/lanes/config.toml")
        ));
        let session = GuestSession::new("guest.exe")
            .with_config_file("/lanes/config.toml")
            .with_config(AppConfig::default());
        assert!(matches!(session.config, Some(ConfigInput::Typed(_))));
    }
}
