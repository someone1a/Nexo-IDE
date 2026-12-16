//! Native GPUI shell renderer for Nexo IDE (`A-010`).

use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Application, Bounds, ClipboardItem, Context, Div, Entity, FocusHandle,
    Focusable, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathPromptOptions, Pixels, Point, SharedString, Stateful, Window, WindowBounds, WindowOptions,
    actions, deferred, div, prelude::*, px, size, svg,
};
use nexo_contracts::explorer::{ExplorerChange, ExplorerEntryKind};
use nexo_contracts::formatter::{
    FormatError, FormatLanguage, FormatProviderId, FormatRequest, FormatVersion, FormatterService,
};
use nexo_contracts::recent::RecentWorkspaceService;
use nexo_contracts::{DocumentId, Revision, WorkspaceId};

use crate::assets::{NexoAssets, icon_for_filename};
use crate::explorer::{
    ExplorerState, InMemoryWorkspaceBackend, OpenedWorkspaceFile, WorkspaceBackend,
    WorkspaceEntryKind, WorkspaceTreeUpdate, collect_workspace_file_paths_checked,
    fetch_directory_snapshot, normalize_rel_display, path_is_inside_recovery,
};
use crate::explorer_mutations_ui::{
    ActiveExplorerMutation, ExplorerDialogKind, ExplorerDialogState,
    check_ambiguous_explorer_paths, check_ambiguous_explorer_rename,
    describe_explorer_mutation_error, execute_explorer_mutation_batch,
    format_explorer_batch_error_message, locks_path_or_case_ambiguous,
    take_explorer_mutation_on_completion, validate_explorer_input,
};
use crate::formatter_ui::{
    FormatterApprovalStage, FormatterUiState, describe_format_error, format_sha256_hex,
    provider_label,
};
use crate::gpui_editor::{EditorView, bind_editor_keys};
use crate::live_server_ui::{
    FinishStartOutcome, FinishStopOutcome, LiveServerStatus, LiveServerUiState,
};
use crate::palette::{
    IdeCommandId, PaletteEntry, PaletteMode, PaletteState, WorkspaceSwitchPrompt,
};
use crate::recent_ui::{
    RecentWorkspaceItem, RecentWorkspacesState, fetch_recent_workspaces, forget_recent_workspace,
};
use crate::search::{
    EVENT_CHANNEL_CAP, GlobalSearchRequest, LocalSearchState, OpenDocumentSnapshot,
    OpenTabSearchInfo, ReplacePreview, SearchMatchEntry, SearchState, SearchWorkerEvent,
    apply_disk_replacements, parse_exclude_globs, run_search_worker, validate_utf8_hit,
};
use crate::shell::{
    ACTIVITY_RAIL_WIDTH, BottomTab, FocusZone, MIN_EDITOR_WIDTH, SPLITTER_HIT_PX,
    STATUS_BAR_HEIGHT, ShellState, SidebarView, SplitterTarget, TITLE_BAR_HEIGHT,
};
use crate::syntax::SyntaxTarget;
use crate::tabs::{
    DocumentSyncState, ReloadCompletionEffect, SaveCompletionEffect, TabId, TabManager,
    describe_service_error,
};
use crate::text_input::{NexoTextInput, bind_text_input_keys};
use crate::theme::{Theme, ThemeId};

actions!(
    nexo_shell,
    [
        TogglePrimarySidebar,
        ToggleBottomPanel,
        ToggleSecondarySidebar,
        ResizePrimaryGrow,
        ResizePrimaryShrink,
        ResizeBottomGrow,
        ResizeBottomShrink,
        ResetSplitters,
        FocusNextZone,
        FocusPrevZone,
        TabNext,
        TabPrev,
        CycleTheme,
        OpenFolder,
        OpenQuickOpen,
        OpenCommandPalette,
        OpenGlobalSearch,
        OpenLocalFind,
        OpenLocalReplace,
        FindNextMatch,
        FindPrevMatch,
        SaveActiveFile,
        FormatDocument,
        ReloadActiveFile,
        CloseActiveTab,
        NextDocumentTab,
        PrevDocumentTab,
        EscapeOverlay,
        TreeUp,
        TreeDown,
        TreeLeft,
        TreeRight,
        TreeHome,
        TreeEnd,
        TreeOpen,
        ToggleLiveServer,
        OpenLiveServerBrowser,
        Quit,
    ]
);

static LOG_SINK: OnceLock<Mutex<Option<File>>> = OnceLock::new();

struct ShellLogger;

impl log::Log for ShellLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        if let Some(sink) = LOG_SINK.get()
            && let Ok(mut guard) = sink.lock()
            && let Some(file) = guard.as_mut()
        {
            let _ = writeln!(
                file,
                "[{}] {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
            let _ = file.flush();
        }
    }

    fn flush(&self) {}
}

fn init_logger(log_path: Option<PathBuf>) {
    let file = log_path.and_then(|p| {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(p)
            .ok()
    });
    let _ = LOG_SINK.set(Mutex::new(file));
    let _ = log::set_logger(&ShellLogger);
    log::set_max_level(log::LevelFilter::Info);
}

#[derive(Clone, Copy, Debug)]
struct DragSplitter {
    target: SplitterTarget,
    start_coord: f32,
    start_size: f32,
}

#[derive(Clone, Debug, Default)]
pub struct ShellOptions {
    pub auto_verify_secs: Option<u64>,
    pub log_file: Option<PathBuf>,
}

/// User interface preferences persisted per workspace.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShellPreferences {
    pub theme: Option<String>,
}

/// Ordered open document tabs and focused tab index for persistence.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShellSessionSnapshot {
    pub tabs: Vec<PathBuf>,
    pub active_tab: Option<usize>,
}

/// Complete serializable UI state snapshot delivered off the UI thread to `crates/app`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellPersistedState {
    pub workspace_id: WorkspaceId,
    pub preferences: ShellPreferences,
    pub session: ShellSessionSnapshot,
}

/// Initial preferences, restored files, and diagnostics injected into `nexo-ui`.
#[derive(Clone, Debug, Default)]
pub struct RestoredWorkspaceState {
    pub preferences: ShellPreferences,
    pub tabs: Vec<OpenedWorkspaceFile>,
    pub active_tab: Option<usize>,
    pub skipped: Vec<PathBuf>,
    pub diagnostic: Option<String>,
}

/// Opened workspace bundle returned by `WorkspaceOpenCallback`.
#[derive(Clone)]
pub struct LoadedWorkspaceLaunch {
    pub canonical_root: PathBuf,
    pub backend: Arc<dyn WorkspaceBackend>,
    pub restored: RestoredWorkspaceState,
    pub on_persist_state: Option<StatePersistCallback>,
}

pub type WorkspaceOpenCallback =
    Arc<dyn Fn(&Path) -> Result<LoadedWorkspaceLaunch, String> + Send + Sync>;

pub type StatePersistCallback =
    Arc<dyn Fn(ShellPersistedState) -> Result<(), String> + Send + Sync>;

pub type WorkspaceAcceptedCallback = Arc<dyn Fn(PathBuf) + Send + Sync>;

pub type LiveUrlOpenerCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Production and demo launch configuration for `NexoShellView` and `run_shell_with_config`.
#[derive(Clone)]
pub struct ShellLaunchConfig {
    pub terminal: Option<Arc<dyn nexo_contracts::terminal::TerminalService>>,
    pub terminal_root: Option<PathBuf>,
    pub formatter: Option<Arc<dyn FormatterService>>,
    pub recent_workspaces: Option<Arc<dyn RecentWorkspaceService>>,
    pub on_workspace_accepted: Option<WorkspaceAcceptedCallback>,
    pub initial_backend: Option<Arc<dyn WorkspaceBackend>>,
    pub initial_state: RestoredWorkspaceState,
    pub empty_workspace_notice: Option<String>,
    pub open_workspace: Option<WorkspaceOpenCallback>,
    pub on_persist_state: Option<StatePersistCallback>,
    pub options: ShellOptions,
    demo_preset: bool,
}

impl Default for ShellLaunchConfig {
    fn default() -> Self {
        Self::production(ShellOptions::default())
    }
}

impl ShellLaunchConfig {
    /// Clean production startup without demo files.
    pub fn production(options: ShellOptions) -> Self {
        Self {
            terminal: None,
            terminal_root: None,
            formatter: None,
            recent_workspaces: None,
            on_workspace_accepted: None,
            initial_backend: None,
            initial_state: RestoredWorkspaceState::default(),
            empty_workspace_notice: None,
            open_workspace: None,
            on_persist_state: None,
            options,
            demo_preset: false,
        }
    }

    /// Demo startup backed by `InMemoryWorkspaceBackend::demo_workspace()`.
    pub fn demo(options: ShellOptions) -> Self {
        Self {
            terminal: None,
            terminal_root: None,
            formatter: None,
            recent_workspaces: None,
            on_workspace_accepted: None,
            initial_backend: Some(InMemoryWorkspaceBackend::demo_workspace()),
            initial_state: RestoredWorkspaceState::default(),
            empty_workspace_notice: None,
            open_workspace: None,
            on_persist_state: None,
            options,
            demo_preset: true,
        }
    }
}

impl ShellOptions {
    pub fn from_args(args: &[String]) -> Self {
        let mut auto_verify_secs = None;
        let mut log_file = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--auto-verify" if i + 1 < args.len() => {
                    auto_verify_secs = args[i + 1].parse::<u64>().ok();
                    i += 2;
                }
                "--log-file" if i + 1 < args.len() => {
                    log_file = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                _ => i += 1,
            }
        }
        Self {
            auto_verify_secs,
            log_file,
        }
    }
}

struct ZoneFocusHandles {
    root: FocusHandle,
    activity: FocusHandle,
    primary: FocusHandle,
    editor: FocusHandle,
    bottom: FocusHandle,
    secondary: FocusHandle,
    status: FocusHandle,
    palette: FocusHandle,
    modal: FocusHandle,
}

impl ZoneFocusHandles {
    fn new(cx: &mut Context<NexoShellView>) -> Self {
        Self {
            root: cx.focus_handle(),
            activity: cx.focus_handle().tab_index(1).tab_stop(true),
            primary: cx.focus_handle().tab_index(2).tab_stop(true),
            editor: cx.focus_handle().tab_index(3).tab_stop(true),
            bottom: cx.focus_handle().tab_index(4).tab_stop(true),
            secondary: cx.focus_handle().tab_index(5).tab_stop(true),
            status: cx.focus_handle().tab_index(6).tab_stop(true),
            palette: cx.focus_handle(),
            modal: cx.focus_handle(),
        }
    }

    fn handle_for(&self, zone: FocusZone) -> &FocusHandle {
        match zone {
            FocusZone::ActivityRail => &self.activity,
            FocusZone::PrimarySidebar => &self.primary,
            FocusZone::EditorArea => &self.editor,
            FocusZone::BottomPanel => &self.bottom,
            FocusZone::SecondarySidebar => &self.secondary,
            FocusZone::StatusBar => &self.status,
        }
    }
}

#[derive(Clone, Debug)]
enum ContextMenuTarget {
    ExplorerRow {
        path: PathBuf,
        kind: WorkspaceEntryKind,
    },
    RecoverySnapshot {
        previous_path: PathBuf,
    },
    DocumentTab {
        tab_id: TabId,
    },
}

#[derive(Clone, Debug)]
struct ContextMenuState {
    position: Point<Pixels>,
    target: ContextMenuTarget,
}

/// Per-tab snapshot captured before async workspace switching to detect concurrent edits or I/O.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TabSwitchFingerprint {
    pub tab_id: TabId,
    pub model_generation: u64,
    pub revision: Revision,
    pub is_dirty: bool,
    pub save_in_flight: bool,
    pub reload_in_flight: bool,
}

/// Authorized origin workspace state used to revalidate after deferred workspace loading or exit drain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSwitchAuthorization {
    pub origin_workspace_id: Option<WorkspaceId>,
    pub origin_epoch: u64,
    pub origin_theme: ThemeId,
    pub origin_focus: FocusZone,
    pub origin_active_tab: Option<TabId>,
    pub origin_persist_seq: u64,
    pub discard_authorized: bool,
    pub fingerprints: Vec<TabSwitchFingerprint>,
}

/// Snapshot of current UI session metadata passed into `WorkspaceSwitchCoordinator`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShellRuntimeSnapshot {
    pub workspace_id: Option<WorkspaceId>,
    pub epoch: u64,
    pub theme_id: ThemeId,
    pub focus_zone: FocusZone,
    pub active_tab: Option<TabId>,
    pub persist_seq: u64,
    pub explorer_mutation_in_flight: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwitchValidationResult {
    Valid,
    Invalidated { reason: &'static str },
}

/// Deterministic state machine for validating `"Guardar todo y abrir"` and deferred workspace
/// switches across concurrent edits, reloads, or new saves.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSwitchCoordinator {
    pub pending_save_all_target: Option<PathBuf>,
    pub in_flight_open: Option<(u64, PathBuf, WorkspaceSwitchAuthorization)>,
    next_seq: u64,
}

impl Default for WorkspaceSwitchCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceSwitchCoordinator {
    pub fn new() -> Self {
        Self {
            pending_save_all_target: None,
            in_flight_open: None,
            next_seq: 0,
        }
    }

    pub fn cancel_pending_save_all(&mut self) -> bool {
        self.pending_save_all_target.take().is_some()
    }

    pub fn begin_save_all(&mut self, target_dir: PathBuf) {
        self.pending_save_all_target = Some(target_dir);
    }

    /// Evaluates whether `"Guardar todo y abrir"` can proceed after a save completes or an edit
    /// occurs. Returns `Some(target_dir)` when every tab is clean and idle.
    pub fn evaluate_save_all_progress(
        &mut self,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> Result<Option<PathBuf>, &'static str> {
        let Some(target) = self.pending_save_all_target.clone() else {
            return Ok(None);
        };
        let mut any_saving = false;
        let mut any_reloading = false;
        for tab in &tabs.tabs {
            let (_, is_dirty) = inspect_editor(tab.id);
            let saving = tab.is_saving || tab.active_save_seq.is_some();
            let reloading = tab.active_reload_seq.is_some();
            if reloading {
                any_reloading = true;
            }
            if is_dirty && !saving {
                self.pending_save_all_target = None;
                return Err("Cambio de carpeta cancelado por ediciones posteriores al guardado.");
            }
            if saving {
                any_saving = true;
            }
        }
        if any_reloading {
            self.pending_save_all_target = None;
            return Err("Cambio de carpeta cancelado por recarga concurrente desde disco.");
        }
        if !any_saving {
            self.pending_save_all_target = None;
            return Ok(Some(target));
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_open(
        &mut self,
        target_dir: PathBuf,
        runtime: ShellRuntimeSnapshot,
        discard_authorized: bool,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> u64 {
        self.pending_save_all_target = None;
        self.next_seq += 1;
        let seq = self.next_seq;
        let auth = authorize_workspace_switch(runtime, discard_authorized, tabs, inspect_editor);
        self.in_flight_open = Some((seq, target_dir, auth));
        seq
    }

    pub fn finish_open(
        &mut self,
        seq: u64,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> Option<(PathBuf, SwitchValidationResult)> {
        let (expected_seq, _, _) = self.in_flight_open.as_ref()?;
        if *expected_seq != seq {
            return None;
        }
        let (_, target_dir, auth) = self.in_flight_open.take()?;
        let validation = revalidate_workspace_switch(&auth, runtime, tabs, inspect_editor);
        Some((target_dir, validation))
    }
}

pub fn capture_tab_fingerprints(
    tabs: &TabManager,
    inspect_editor: impl Fn(TabId) -> (Revision, bool),
) -> Vec<TabSwitchFingerprint> {
    tabs.tabs
        .iter()
        .map(|tab| {
            let (revision, is_dirty) = inspect_editor(tab.id);
            TabSwitchFingerprint {
                tab_id: tab.id,
                model_generation: tab.model_generation,
                revision,
                is_dirty,
                save_in_flight: tab.is_saving || tab.active_save_seq.is_some(),
                reload_in_flight: tab.active_reload_seq.is_some(),
            }
        })
        .collect()
}

pub fn authorize_workspace_switch(
    runtime: ShellRuntimeSnapshot,
    discard_authorized: bool,
    tabs: &TabManager,
    inspect_editor: impl Fn(TabId) -> (Revision, bool),
) -> WorkspaceSwitchAuthorization {
    WorkspaceSwitchAuthorization {
        origin_workspace_id: runtime.workspace_id,
        origin_epoch: runtime.epoch,
        origin_theme: runtime.theme_id,
        origin_focus: runtime.focus_zone,
        origin_active_tab: runtime.active_tab,
        origin_persist_seq: runtime.persist_seq,
        discard_authorized,
        fingerprints: capture_tab_fingerprints(tabs, inspect_editor),
    }
}

pub fn revalidate_workspace_switch(
    auth: &WorkspaceSwitchAuthorization,
    runtime: ShellRuntimeSnapshot,
    tabs: &TabManager,
    inspect_editor: impl Fn(TabId) -> (Revision, bool),
) -> SwitchValidationResult {
    if runtime.workspace_id != auth.origin_workspace_id || runtime.epoch != auth.origin_epoch {
        return SwitchValidationResult::Invalidated {
            reason: "El workspace activo cambió antes de completar la operación.",
        };
    }
    if runtime.explorer_mutation_in_flight {
        return SwitchValidationResult::Invalidated {
            reason: "Hay una mutación del explorador en curso; espera a que finalice.",
        };
    }
    if runtime.theme_id != auth.origin_theme
        || runtime.focus_zone != auth.origin_focus
        || runtime.active_tab != auth.origin_active_tab
        || runtime.persist_seq != auth.origin_persist_seq
    {
        return SwitchValidationResult::Invalidated {
            reason: "Las preferencias, el foco o las pestañas cambiaron durante la carga; se conservó el estado vigente.",
        };
    }
    let current = capture_tab_fingerprints(tabs, inspect_editor);
    if !auth.discard_authorized
        && current
            .iter()
            .any(|fp| fp.is_dirty || fp.save_in_flight || fp.reload_in_flight)
    {
        return SwitchValidationResult::Invalidated {
            reason: "Se detectaron modificaciones o guardados durante la operación.",
        };
    }
    if current != auth.fingerprints {
        return SwitchValidationResult::Invalidated {
            reason: "El estado de las pestañas cambió tras confirmar; vuelve a decidir.",
        };
    }
    SwitchValidationResult::Valid
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PersistDrainOutcome {
    Completed { error: Option<String> },
    TimedOut,
    WorkerStopped,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExitPromptState {
    pub dirty_titles: Vec<String>,
    pub saving_tabs: Vec<TabId>,
    pub persist_error: Option<String>,
}

/// Fail-closed policy for native window close callbacks: any update error keeps the window open.
pub fn fail_closed_close_result(update_result: Option<bool>) -> bool {
    matches!(update_result, Some(true))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExitStep {
    KeepOpen,
    StartPersistDrain { discard_dirty: bool },
    QuitNow,
}

/// Unified exit state machine for `Ctrl+Q`, native window close, save-all, discard, retry, and
/// quit-without-session. Preserves exact document authorizations across persistence retries.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExitCoordinator {
    pub authorization: Option<WorkspaceSwitchAuthorization>,
    pub save_all_pending: bool,
    pub drain_in_flight: bool,
    pub authorized_to_quit: bool,
    pub prompt: Option<ExitPromptState>,
}

impl ExitCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request_exit(
        &mut self,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> ExitStep {
        if self.authorized_to_quit {
            return ExitStep::QuitNow;
        }
        if self.drain_in_flight || runtime.explorer_mutation_in_flight {
            return ExitStep::KeepOpen;
        }
        let (dirty_titles, _dirty_ids, saving_ids) = collect_unsaved_for_switch(tabs, |id| {
            let (_, dirty) = inspect_editor(id);
            dirty
        });
        let reloading = tabs.tabs.iter().any(|t| t.active_reload_seq.is_some());
        if !dirty_titles.is_empty() || !saving_ids.is_empty() || reloading {
            self.authorization = None;
            self.prompt = Some(ExitPromptState {
                dirty_titles,
                saving_tabs: saving_ids,
                persist_error: None,
            });
            return ExitStep::KeepOpen;
        }
        self.authorization = Some(authorize_workspace_switch(
            runtime,
            false,
            tabs,
            inspect_editor,
        ));
        ExitStep::StartPersistDrain {
            discard_dirty: false,
        }
    }

    pub fn authorize_discard_and_exit(
        &mut self,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> ExitStep {
        if runtime.explorer_mutation_in_flight {
            return ExitStep::KeepOpen;
        }
        self.save_all_pending = false;
        self.prompt = None;
        self.authorization = Some(authorize_workspace_switch(
            runtime,
            true,
            tabs,
            inspect_editor,
        ));
        ExitStep::StartPersistDrain {
            discard_dirty: true,
        }
    }

    pub fn mark_drain_started(&mut self, enqueued_seq: Option<u64>) {
        self.drain_in_flight = true;
        if let (Some(seq), Some(auth)) = (enqueued_seq, self.authorization.as_mut()) {
            auth.origin_persist_seq = seq;
        }
    }

    pub fn finish_drain(
        &mut self,
        outcome: PersistDrainOutcome,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> Result<ExitStep, &'static str> {
        self.drain_in_flight = false;
        self.revalidate_authorization(runtime, tabs, &inspect_editor)?;
        match outcome {
            PersistDrainOutcome::Completed { error: None } => {
                self.prompt = None;
                self.authorized_to_quit = true;
                Ok(ExitStep::QuitNow)
            }
            PersistDrainOutcome::Completed { error: Some(err) } => {
                self.prompt = Some(ExitPromptState {
                    dirty_titles: Vec::new(),
                    saving_tabs: Vec::new(),
                    persist_error: Some(err),
                });
                Ok(ExitStep::KeepOpen)
            }
            PersistDrainOutcome::TimedOut => {
                self.prompt = Some(ExitPromptState {
                    dirty_titles: Vec::new(),
                    saving_tabs: Vec::new(),
                    persist_error: Some("Tiempo de espera agotado al persistir la sesión.".into()),
                });
                Ok(ExitStep::KeepOpen)
            }
            PersistDrainOutcome::WorkerStopped => {
                self.prompt = Some(ExitPromptState {
                    dirty_titles: Vec::new(),
                    saving_tabs: Vec::new(),
                    persist_error: Some(
                        "El escritor de sesión se detuvo antes de confirmar el guardado.".into(),
                    ),
                });
                Ok(ExitStep::KeepOpen)
            }
        }
    }

    pub fn retry_persist_and_exit(
        &mut self,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> Result<ExitStep, &'static str> {
        if self.drain_in_flight {
            return Ok(ExitStep::KeepOpen);
        }
        self.revalidate_authorization(runtime, tabs, &inspect_editor)?;
        let discard_dirty = self
            .authorization
            .as_ref()
            .is_some_and(|a| a.discard_authorized);
        self.prompt = None;
        Ok(ExitStep::StartPersistDrain { discard_dirty })
    }

    /// Authorizes skipping session metadata persistence ONLY when the preserved document
    /// authorization still matches every live tab; never discards unconfirmed code edits.
    pub fn exit_without_saving_session(
        &mut self,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: impl Fn(TabId) -> (Revision, bool),
    ) -> Result<ExitStep, &'static str> {
        self.revalidate_authorization(runtime, tabs, &inspect_editor)?;
        self.prompt = None;
        self.authorized_to_quit = true;
        Ok(ExitStep::QuitNow)
    }

    fn revalidate_authorization(
        &mut self,
        runtime: ShellRuntimeSnapshot,
        tabs: &TabManager,
        inspect_editor: &impl Fn(TabId) -> (Revision, bool),
    ) -> Result<(), &'static str> {
        let Some(auth) = self.authorization.as_ref() else {
            self.open_dirty_prompt_if_needed(tabs, inspect_editor);
            return Err("No existe una autorización vigente para cerrar.");
        };
        if let SwitchValidationResult::Invalidated { reason } =
            revalidate_workspace_switch(auth, runtime, tabs, inspect_editor)
        {
            self.authorization = None;
            self.open_dirty_prompt_if_needed(tabs, inspect_editor);
            return Err(reason);
        }
        Ok(())
    }

    fn open_dirty_prompt_if_needed(
        &mut self,
        tabs: &TabManager,
        inspect_editor: &impl Fn(TabId) -> (Revision, bool),
    ) {
        let (dirty_titles, _dirty_ids, saving_ids) = collect_unsaved_for_switch(tabs, |id| {
            let (_, dirty) = inspect_editor(id);
            dirty
        });
        let reloading = tabs.tabs.iter().any(|t| t.active_reload_seq.is_some());
        if !dirty_titles.is_empty() || !saving_ids.is_empty() || reloading {
            self.prompt = Some(ExitPromptState {
                dirty_titles,
                saving_tabs: saving_ids,
                persist_error: None,
            });
        } else {
            self.prompt = None;
        }
    }
}

struct QueuedPersistJob {
    seq: u64,
    epoch: u64,
    state: ShellPersistedState,
    callback: StatePersistCallback,
}

struct PersistQueueState {
    next_seq: u64,
    active_job: bool,
    worker_alive: bool,
    pending: VecDeque<QueuedPersistJob>,
    last_error: Option<(u64, WorkspaceId, String)>,
    closed: bool,
}

impl Default for PersistQueueState {
    fn default() -> Self {
        Self {
            next_seq: 0,
            active_job: false,
            worker_alive: true,
            pending: VecDeque::new(),
            last_error: None,
            closed: false,
        }
    }
}

struct OrderedPersistenceShared {
    state: Mutex<PersistQueueState>,
    cv: Condvar,
}

/// Serialized single-writer persistence worker executing state snapshots strictly in emit order
/// off the UI thread, catching callback panics, supporting bounded drains, and surfacing errors.
#[derive(Clone)]
pub struct OrderedPersistenceQueue {
    shared: Arc<OrderedPersistenceShared>,
    handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Default for OrderedPersistenceQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl OrderedPersistenceQueue {
    pub fn new() -> Self {
        let shared = Arc::new(OrderedPersistenceShared {
            state: Mutex::new(PersistQueueState::default()),
            cv: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("nexo-persist".to_string())
            .spawn(move || {
                loop {
                    let job = {
                        let mut guard = worker_shared.state.lock().expect("persist lock");
                        while guard.pending.is_empty() && !guard.closed {
                            guard = worker_shared.cv.wait(guard).expect("persist condvar");
                        }
                        if guard.pending.is_empty() && guard.closed {
                            guard.worker_alive = false;
                            worker_shared.cv.notify_all();
                            return;
                        }
                        guard.active_job = true;
                        guard.pending.pop_front().expect("checked non-empty")
                    };

                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        (job.callback)(job.state.clone())
                    }));

                    let mut guard = worker_shared.state.lock().expect("persist lock");
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            guard.last_error = Some((job.seq, job.state.workspace_id, err));
                        }
                        Err(_) => {
                            guard.last_error = Some((
                                job.seq,
                                job.state.workspace_id,
                                "El escritor de sesión falló inesperadamente (panic).".into(),
                            ));
                        }
                    }
                    guard.active_job = false;
                    if guard.pending.is_empty() || guard.closed {
                        worker_shared.cv.notify_all();
                    }
                }
            })
            .expect("spawn persistence thread");
        Self {
            shared,
            handle: Arc::new(Mutex::new(Some(join))),
        }
    }

    pub fn current_seq(&self) -> u64 {
        self.shared.state.lock().expect("persist lock").next_seq
    }

    pub fn enqueue(
        &self,
        epoch: u64,
        state: ShellPersistedState,
        callback: StatePersistCallback,
    ) -> Result<u64, &'static str> {
        let mut guard = self.shared.state.lock().expect("persist lock");
        if guard.closed || !guard.worker_alive {
            return Err("El trabajador de persistencia ya está detenido.");
        }
        guard.next_seq += 1;
        let seq = guard.next_seq;
        let ws_id = state.workspace_id;
        if let Some(last) = guard.pending.back_mut()
            && last.epoch == epoch
            && last.state.workspace_id == ws_id
        {
            last.seq = seq;
            last.state = state;
            last.callback = callback;
        } else {
            guard.pending.push_back(QueuedPersistJob {
                seq,
                epoch,
                state,
                callback,
            });
        }
        self.shared.cv.notify_all();
        Ok(seq)
    }

    /// Bounded drain returning completion/error, timeout, or stopped-worker status.
    pub fn flush_with_timeout(&self, timeout: Duration) -> PersistDrainOutcome {
        let deadline = Instant::now() + timeout;
        let mut guard = self.shared.state.lock().expect("persist lock");
        loop {
            if !guard.active_job && guard.pending.is_empty() {
                let error = guard.last_error.take().map(|(_, _, msg)| msg);
                return PersistDrainOutcome::Completed { error };
            }
            if !guard.worker_alive {
                return PersistDrainOutcome::WorkerStopped;
            }
            let now = Instant::now();
            if now >= deadline {
                return PersistDrainOutcome::TimedOut;
            }
            let (next_guard, wait_res) = self
                .shared
                .cv
                .wait_timeout(guard, deadline - now)
                .expect("persist timeout condvar");
            guard = next_guard;
            if wait_res.timed_out()
                && (guard.active_job || !guard.pending.is_empty())
                && Instant::now() >= deadline
            {
                return if !guard.worker_alive {
                    PersistDrainOutcome::WorkerStopped
                } else {
                    PersistDrainOutcome::TimedOut
                };
            }
        }
    }

    pub fn flush(&self) -> PersistDrainOutcome {
        self.flush_with_timeout(Duration::from_secs(5))
    }

    pub fn take_error_for_workspace(
        &self,
        workspace_id: WorkspaceId,
        latest_seq: u64,
    ) -> Option<String> {
        let mut guard = self.shared.state.lock().expect("persist lock");
        if let Some((seq, ws, _)) = guard.last_error.as_ref()
            && *ws == workspace_id
            && *seq >= latest_seq
        {
            return guard.last_error.take().map(|(_, _, msg)| msg);
        }
        None
    }

    pub fn shutdown_with_timeout(&self, timeout: Duration) -> PersistDrainOutcome {
        {
            let mut guard = self.shared.state.lock().expect("persist lock");
            guard.closed = true;
            self.shared.cv.notify_all();
        }
        let outcome = self.flush_with_timeout(timeout);
        let worker_exited = !self.shared.state.lock().expect("persist lock").worker_alive;
        if worker_exited && let Some(join) = self.handle.lock().expect("handle lock").take() {
            let _ = join.join();
        }
        outcome
    }
}

pub struct NexoShellView {
    state: ShellState,
    theme: Theme,
    handles: ZoneFocusHandles,
    backend: Option<Arc<dyn WorkspaceBackend>>,
    workspace_epoch: u64,
    persist_seq: u64,
    persist_queue: OrderedPersistenceQueue,
    switch_coord: WorkspaceSwitchCoordinator,
    explorer: ExplorerState,
    quick_open_files: Vec<PathBuf>,
    quick_open_seq: u64,
    workspace_watch: Option<gpui::Task<()>>,
    palette: PaletteState,
    switch_prompt: Option<WorkspaceSwitchPrompt>,
    exit_coord: ExitCoordinator,
    open_workspace_cb: Option<WorkspaceOpenCallback>,
    persist_state_cb: Option<StatePersistCallback>,
    terminal: Option<Entity<crate::gpui_terminal::TerminalPanelView>>,
    workspace_root: Option<PathBuf>,
    formatter: Option<Arc<dyn FormatterService>>,
    formatter_ui: FormatterUiState,
    fmt_input_a: Entity<NexoTextInput>,
    fmt_input_b: Entity<NexoTextInput>,
    fmt_input_c: Entity<NexoTextInput>,
    fmt_input_ver: Entity<NexoTextInput>,
    recent_workspaces: Option<Arc<dyn RecentWorkspaceService>>,
    recent_state: RecentWorkspacesState,
    recent_list_focus: FocusHandle,
    on_workspace_accepted: Option<WorkspaceAcceptedCallback>,
    empty_workspace_notice: Option<String>,
    welcome_open_error: Option<String>,
    pending_welcome_file: Option<PathBuf>,
    tabs: TabManager,
    editors: HashMap<TabId, Entity<EditorView>>,
    context_menu: Option<ContextMenuState>,
    explorer_dialog: Option<ExplorerDialogState>,
    explorer_op_seq: u64,
    active_explorer_mutation: Option<ActiveExplorerMutation>,
    explorer_dialog_focus: FocusHandle,
    explorer_input: Entity<NexoTextInput>,
    search: SearchState,
    search_query_input: Entity<NexoTextInput>,
    search_replace_input: Entity<NexoTextInput>,
    search_exclude_input: Entity<NexoTextInput>,
    local_search: LocalSearchState,
    local_find_input: Entity<NexoTextInput>,
    local_replace_input: Entity<NexoTextInput>,
    status_notice: Option<String>,
    dragging: Option<DragSplitter>,
    resize_events: usize,
    settings_focus: FocusHandle,
    settings_selected_idx: usize,
    live_server: LiveServerUiState,
    live_url_opener: Option<LiveUrlOpenerCallback>,
}

impl Drop for NexoShellView {
    fn drop(&mut self) {
        self.live_server.cancel_immediate();
        self.search.cancel_active();
        let _ = self
            .persist_queue
            .shutdown_with_timeout(Duration::from_millis(50));
    }
}

impl NexoShellView {
    pub fn recent_workspaces(&self) -> Option<&dyn RecentWorkspaceService> {
        self.recent_workspaces.as_deref()
    }

    pub fn formatter(&self) -> Option<&dyn FormatterService> {
        self.formatter.as_deref()
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_config(ShellLaunchConfig::demo(ShellOptions::default()), window, cx)
    }

    pub fn new_with_backend(
        backend: Arc<dyn WorkspaceBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
        cfg.initial_backend = Some(backend);
        Self::new_with_config(cfg, window, cx)
    }

    pub fn new_with_config(
        config: ShellLaunchConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut state = ShellState::default();
        let vp = window.viewport_size();
        state.apply_viewport(f32::from(vp.width), f32::from(vp.height));
        if let Some(theme_id) = ThemeId::from_slug(
            config
                .initial_state
                .preferences
                .theme
                .as_deref()
                .unwrap_or_default(),
        ) {
            state.theme_id = theme_id;
        }
        let theme = Theme::builtin(state.theme_id);
        let handles = ZoneFocusHandles::new(cx);
        let workspace_root = config.terminal_root.clone();
        let terminal = config.terminal.map(|service| {
            cx.new(|cx| {
                crate::gpui_terminal::TerminalPanelView::new(
                    Some(service),
                    config.terminal_root,
                    state.theme_id,
                    theme.clone(),
                    cx.focus_handle(),
                )
            })
        });
        let explorer_input =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Escribe el nombre…", cx));
        cx.observe(&explorer_input, |this: &mut Self, _, cx| {
            if let Some(d) = this.explorer_dialog.as_mut() {
                d.error = None;
            }
            cx.notify();
        })
        .detach();
        let search_query_input =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Buscar en archivos…", cx));
        let search_replace_input =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Reemplazar por…", cx));
        let search_exclude_input =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Excluir globs (ej. *.spec.ts)", cx));
        let local_find_input =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Buscar en documento…", cx));
        let local_replace_input =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Reemplazar en documento…", cx));

        cx.observe(&search_query_input, |this: &mut Self, input, cx| {
            let text = input.read(cx).text().to_string();
            this.search.query = text.clone();
            if this
                .search
                .preview
                .as_ref()
                .is_some_and(|p| p.query != text)
            {
                this.search.preview = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&search_replace_input, |this: &mut Self, input, cx| {
            let text = input.read(cx).text().to_string();
            this.search.replace_text = text.clone();
            if this
                .search
                .preview
                .as_ref()
                .is_some_and(|p| p.replacement != text)
            {
                this.search.preview = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&search_exclude_input, |this: &mut Self, input, cx| {
            this.search.exclude_text = input.read(cx).text().to_string();
            cx.notify();
        })
        .detach();
        cx.observe(&local_find_input, |this: &mut Self, _, cx| {
            if this.local_search.open {
                this.recompute_local_search(true, cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe(&local_replace_input, |this: &mut Self, input, cx| {
            this.local_search.replace_text = input.read(cx).text().to_string();
            cx.notify();
        })
        .detach();
        let fmt_input_a =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Ruta ejecutable (Node o Biome)…", cx));
        let fmt_input_b =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Ruta CLI de Prettier…", cx));
        let fmt_input_c =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Ruta package.json de Prettier…", cx));
        let fmt_input_ver =
            cx.new(|cx| NexoTextInput::new(theme.clone(), "Versión (ej. 3.6.2)…", cx));
        cx.observe(&fmt_input_a, |this: &mut Self, inp, cx| {
            let txt = inp.read(cx).text().to_string();
            if let Some(m) = this.formatter_ui.approval_modal.as_mut() {
                match m.provider {
                    FormatProviderId::Prettier => m.node_path = txt,
                    FormatProviderId::Biome => m.biome_path = txt,
                }
                m.error = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&fmt_input_b, |this: &mut Self, inp, cx| {
            let txt = inp.read(cx).text().to_string();
            if let Some(m) = this.formatter_ui.approval_modal.as_mut() {
                m.cli_path = txt;
                m.error = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&fmt_input_c, |this: &mut Self, inp, cx| {
            let txt = inp.read(cx).text().to_string();
            if let Some(m) = this.formatter_ui.approval_modal.as_mut() {
                m.package_path = txt;
                m.error = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&fmt_input_ver, |this: &mut Self, inp, cx| {
            let txt = inp.read(cx).text().to_string();
            if let Some(m) = this.formatter_ui.approval_modal.as_mut() {
                m.version_input = txt;
                m.error = None;
            }
            cx.notify();
        })
        .detach();
        let initial_name = config
            .initial_backend
            .as_ref()
            .map(|b| b.workspace_name().to_string())
            .unwrap_or_else(|| "Sin workspace".to_string());
        let explorer = ExplorerState::new(initial_name);
        let empty_notice = config.empty_workspace_notice.clone();

        let mut view = Self {
            state,
            theme,
            handles,
            backend: config.initial_backend,
            workspace_epoch: 1,
            persist_seq: 0,
            persist_queue: OrderedPersistenceQueue::new(),
            switch_coord: WorkspaceSwitchCoordinator::new(),
            explorer,
            quick_open_files: Vec::new(),
            quick_open_seq: 0,
            workspace_watch: None,
            palette: PaletteState::default(),
            switch_prompt: None,
            exit_coord: ExitCoordinator::new(),
            open_workspace_cb: config.open_workspace,
            persist_state_cb: config.on_persist_state,
            terminal,
            workspace_root,
            formatter: config.formatter,
            formatter_ui: FormatterUiState::default(),
            fmt_input_a,
            fmt_input_b,
            fmt_input_c,
            fmt_input_ver,
            recent_workspaces: config.recent_workspaces,
            recent_state: RecentWorkspacesState::default(),
            recent_list_focus: cx.focus_handle(),
            on_workspace_accepted: config.on_workspace_accepted,
            empty_workspace_notice: empty_notice.clone(),
            welcome_open_error: None,
            pending_welcome_file: None,
            tabs: TabManager::new(),
            editors: HashMap::new(),
            context_menu: None,
            explorer_dialog: None,
            explorer_op_seq: 0,
            active_explorer_mutation: None,
            explorer_dialog_focus: cx.focus_handle(),
            explorer_input,
            search: SearchState::new(),
            search_query_input,
            search_replace_input,
            search_exclude_input,
            local_search: LocalSearchState::default(),
            local_find_input,
            local_replace_input,
            status_notice: empty_notice,
            dragging: None,
            resize_events: 0,
            settings_focus: cx.focus_handle(),
            settings_selected_idx: 0,
            live_server: LiveServerUiState::default(),
            live_url_opener: None,
        };

        if view.backend.is_some() {
            view.start_workspace_watch(cx);
            view.apply_restored_state(&config.initial_state, false, cx);
            view.refresh_explorer_dir(PathBuf::new(), cx);
            view.refresh_quick_open_index(cx);
            if config.demo_preset {
                view.explorer.expand_dir(Path::new("src"));
                view.refresh_explorer_dir(PathBuf::from("src"), cx);
                if view.tabs.tabs.is_empty() {
                    view.open_workspace_file(PathBuf::from("README.md"), false, true, cx);
                }
            }
        } else {
            view.state.focus_zone = FocusZone::EditorArea;
        }

        if view.recent_workspaces.is_some() {
            view.refresh_recent_workspaces(cx);
        }
        view.focus_active_zone(window, cx);
        let root_entity = cx.entity();
        window.on_window_should_close(cx, move |window, cx| {
            let allow =
                root_entity.update(cx, |view, cx| view.handle_window_should_close(window, cx));
            fail_closed_close_result(Some(allow))
        });
        view
    }

    fn current_workspace_token(&self) -> Option<(WorkspaceId, u64)> {
        self.backend
            .as_ref()
            .map(|b| (b.workspace_id(), self.workspace_epoch))
    }

    fn runtime_snapshot(&self) -> ShellRuntimeSnapshot {
        ShellRuntimeSnapshot {
            workspace_id: self.backend.as_ref().map(|b| b.workspace_id()),
            epoch: self.workspace_epoch,
            theme_id: self.state.theme_id,
            focus_zone: self.state.focus_zone,
            active_tab: self.tabs.active,
            persist_seq: self.persist_seq,
            explorer_mutation_in_flight: self.active_explorer_mutation.is_some(),
        }
    }

    fn is_workspace_or_exit_transition_active(&self) -> bool {
        self.switch_coord.pending_save_all_target.is_some()
            || self.switch_coord.in_flight_open.is_some()
            || self.switch_prompt.is_some()
            || self.exit_coord.drain_in_flight
            || self.exit_coord.save_all_pending
            || self.exit_coord.authorized_to_quit
            || self.exit_coord.prompt.is_some()
    }

    fn is_workspace_current(&self, expected: (WorkspaceId, u64)) -> bool {
        self.current_workspace_token() == Some(expected)
    }

    fn workspace_display_name(&self) -> &str {
        self.backend
            .as_ref()
            .map(|b| b.workspace_name())
            .unwrap_or("Sin carpeta")
    }

    fn apply_theme_id(&mut self, theme_id: ThemeId, persist: bool, cx: &mut Context<Self>) {
        self.state.theme_id = theme_id;
        self.theme = Theme::builtin(theme_id);
        let next_theme = self.theme.clone();
        if let Some(panel) = &self.terminal {
            panel.update(cx, |view, cx| {
                view.set_theme(theme_id, next_theme.clone(), cx)
            });
        }
        self.explorer_input
            .update(cx, |inp, cx| inp.set_theme(next_theme.clone(), cx));
        for inp in [
            &self.fmt_input_a,
            &self.fmt_input_b,
            &self.fmt_input_c,
            &self.fmt_input_ver,
        ] {
            inp.update(cx, |i, cx| i.set_theme(next_theme.clone(), cx));
        }
        for input in [
            &self.search_query_input,
            &self.search_replace_input,
            &self.search_exclude_input,
            &self.local_find_input,
            &self.local_replace_input,
        ] {
            input.update(cx, |inp, cx| inp.set_theme(next_theme.clone(), cx));
        }
        for editor in self.editors.values() {
            let cloned = next_theme.clone();
            editor.update(cx, |ed, cx| ed.set_theme(cloned, cx));
        }
        log::info!(target: "nexo_shell", "theme_changed id={}", self.theme.id);
        if persist {
            self.schedule_persist_state(cx);
        }
        cx.notify();
    }

    fn apply_restored_state(
        &mut self,
        restored: &RestoredWorkspaceState,
        apply_theme: bool,
        cx: &mut Context<Self>,
    ) {
        if apply_theme
            && let Some(slug) = restored.preferences.theme.as_deref()
            && let Some(theme_id) = ThemeId::from_slug(slug)
        {
            self.apply_theme_id(theme_id, false, cx);
        }

        for opened in &restored.tabs {
            let title = opened
                .relative_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| normalize_rel_display(&opened.relative_path));
            let ro = path_is_inside_recovery(&opened.relative_path);
            self.mount_editor_tab_internal(
                title,
                Some(opened.relative_path.clone()),
                opened.text.clone(),
                ro,
                false,
                false,
                cx,
            );
        }

        if let Some(active_idx) = restored.active_tab
            && let Some(tab) = self.tabs.tabs.get(active_idx)
        {
            let target_id = tab.id;
            self.tabs.activate(target_id);
        }
        self.sync_active_syntax(cx);

        if !self.tabs.tabs.is_empty() {
            self.state.focus_zone = FocusZone::EditorArea;
        }

        let mut notices = Vec::new();
        if !restored.skipped.is_empty() {
            notices.push(format!(
                "Sesión restaurada ({} omitida(s))",
                restored.skipped.len()
            ));
        }
        if let Some(diag) = &restored.diagnostic {
            notices.push(format!("Aviso de sesión: {diag}"));
        }
        if !notices.is_empty() {
            self.status_notice = Some(notices.join(" · "));
        }
    }

    fn schedule_persist_state(&mut self, cx: &mut Context<Self>) {
        let Some(cb) = self.persist_state_cb.clone() else {
            return;
        };
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let ws_id = backend.workspace_id();
        let epoch = self.workspace_epoch;
        let expected_ws = (ws_id, epoch);
        let snapshot = build_persisted_state(ws_id, self.state.theme_id, &self.tabs);
        let Ok(seq) = self.persist_queue.enqueue(epoch, snapshot, cb) else {
            self.status_notice = Some("El trabajador de persistencia ya está detenido.".into());
            cx.notify();
            return;
        };
        self.persist_seq = seq;

        let queue = self.persist_queue.clone();
        let task = cx.background_spawn(async move {
            match queue.flush_with_timeout(Duration::from_secs(2)) {
                PersistDrainOutcome::Completed { .. } => queue.take_error_for_workspace(ws_id, seq),
                PersistDrainOutcome::TimedOut => {
                    Some("Tiempo de espera agotado al persistir la sesión.".into())
                }
                PersistDrainOutcome::WorkerStopped => {
                    Some("El escritor de sesión se detuvo inesperadamente.".into())
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let err_opt = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) || seq != view.persist_seq {
                    return;
                }
                if let Some(err) = err_opt {
                    log::warn!(target: "nexo_shell", "persist_state_failed err={err}");
                    view.status_notice = Some(format!("No se pudo guardar la sesión: {err}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn handle_window_should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.request_app_exit(window, cx)
    }

    fn on_quit_requested(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        if self.request_app_exit(window, cx) {
            cx.quit();
        }
    }

    fn request_app_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.context_menu = None;
        self.palette.close();
        if self.active_explorer_mutation.is_some() {
            self.status_notice = Some(
                "Hay una mutación del explorador en curso; espera a que finalice antes de salir."
                    .into(),
            );
            self.focus_active_zone(window, cx);
            cx.notify();
            return false;
        }
        let runtime = self.runtime_snapshot();
        let editors = &self.editors;
        let step = self.exit_coord.request_exit(runtime, &self.tabs, |id| {
            Self::inspect_editor_map(editors, id, cx)
        });
        match step {
            ExitStep::QuitNow => true,
            ExitStep::KeepOpen => {
                self.focus_active_zone(window, cx);
                cx.notify();
                false
            }
            ExitStep::StartPersistDrain { .. } => {
                self.start_exit_persist_drain(cx);
                false
            }
        }
    }

    fn begin_save_all_and_exit(&mut self, cx: &mut Context<Self>) {
        self.exit_coord.prompt = None;
        let (_dirty_titles, dirty_ids, saving_ids) = collect_unsaved_for_switch(&self.tabs, |id| {
            self.editors
                .get(&id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty())
        });
        if self.active_explorer_mutation.is_some()
            || !saving_ids.is_empty()
            || self.tabs.tabs.iter().any(|t| t.active_reload_seq.is_some())
        {
            self.status_notice =
                Some("Hay operaciones de disco en curso; espera antes de salir.".into());
            cx.notify();
            return;
        }
        if dirty_ids.is_empty() {
            let runtime = self.runtime_snapshot();
            let editors = &self.editors;
            let step = self.exit_coord.request_exit(runtime, &self.tabs, |id| {
                Self::inspect_editor_map(editors, id, cx)
            });
            match step {
                ExitStep::QuitNow => cx.quit(),
                ExitStep::StartPersistDrain { .. } => self.start_exit_persist_drain(cx),
                ExitStep::KeepOpen => cx.notify(),
            }
            return;
        }
        self.exit_coord.save_all_pending = true;
        for tab_id in dirty_ids {
            if !self.exit_coord.save_all_pending {
                break;
            }
            self.save_tab(tab_id, false, cx);
        }
    }

    fn advance_pending_exit_save_all(&mut self, cx: &mut Context<Self>) {
        if !self.exit_coord.save_all_pending {
            return;
        }
        let mut any_saving = false;
        let mut any_reloading = false;
        for tab in &self.tabs.tabs {
            let (_, dirty) = Self::inspect_editor_map(&self.editors, tab.id, cx);
            let saving = tab.is_saving || tab.active_save_seq.is_some();
            if tab.active_reload_seq.is_some() {
                any_reloading = true;
            }
            if dirty && !saving {
                self.exit_coord.save_all_pending = false;
                self.status_notice =
                    Some("Salida cancelada por ediciones posteriores al guardado.".into());
                cx.notify();
                return;
            }
            if saving {
                any_saving = true;
            }
        }
        if any_reloading {
            self.exit_coord.save_all_pending = false;
            self.status_notice =
                Some("Salida cancelada por recarga concurrente desde disco.".into());
            cx.notify();
            return;
        }
        if !any_saving {
            self.exit_coord.save_all_pending = false;
            let runtime = self.runtime_snapshot();
            let editors = &self.editors;
            match self.exit_coord.request_exit(runtime, &self.tabs, |id| {
                Self::inspect_editor_map(editors, id, cx)
            }) {
                ExitStep::QuitNow => cx.quit(),
                ExitStep::StartPersistDrain { .. } => self.start_exit_persist_drain(cx),
                ExitStep::KeepOpen => cx.notify(),
            }
        }
    }

    fn start_exit_persist_drain(&mut self, cx: &mut Context<Self>) {
        if self.exit_coord.drain_in_flight {
            return;
        }
        let Some(cb) = self.persist_state_cb.clone() else {
            let runtime = self.runtime_snapshot();
            let editors = &self.editors;
            match self.exit_coord.finish_drain(
                PersistDrainOutcome::Completed { error: None },
                runtime,
                &self.tabs,
                |id| Self::inspect_editor_map(editors, id, cx),
            ) {
                Ok(ExitStep::QuitNow) => cx.quit(),
                Ok(ExitStep::KeepOpen | ExitStep::StartPersistDrain { .. }) => cx.notify(),
                Err(reason) => {
                    self.status_notice = Some(reason.into());
                    cx.notify();
                }
            }
            return;
        };

        let Some(backend) = self.backend.as_ref() else {
            self.exit_coord.authorized_to_quit = true;
            cx.quit();
            return;
        };

        let ws_id = backend.workspace_id();
        let snapshot = build_persisted_state(ws_id, self.state.theme_id, &self.tabs);
        let seq = match self
            .persist_queue
            .enqueue(self.workspace_epoch, snapshot, cb)
        {
            Ok(seq) => seq,
            Err(err) => {
                self.exit_coord.prompt = Some(ExitPromptState {
                    dirty_titles: Vec::new(),
                    saving_tabs: Vec::new(),
                    persist_error: Some(err.into()),
                });
                cx.notify();
                return;
            }
        };
        self.persist_seq = seq;
        self.exit_coord.mark_drain_started(Some(seq));
        self.status_notice = Some("Guardando sesión antes de salir…".into());
        cx.notify();

        let queue = self.persist_queue.clone();
        let task =
            cx.background_spawn(async move { queue.flush_with_timeout(Duration::from_secs(2)) });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                let runtime = view.runtime_snapshot();
                let editors = &view.editors;
                match view
                    .exit_coord
                    .finish_drain(outcome, runtime, &view.tabs, |id| {
                        Self::inspect_editor_map(editors, id, cx)
                    }) {
                    Ok(ExitStep::QuitNow) => cx.quit(),
                    Ok(ExitStep::KeepOpen | ExitStep::StartPersistDrain { .. }) => cx.notify(),
                    Err(reason) => {
                        view.status_notice = Some(reason.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn active_editor(&self) -> Option<&Entity<EditorView>> {
        let id = self.tabs.active?;
        self.editors.get(&id)
    }

    fn sync_active_syntax(&mut self, cx: &mut Context<Self>) {
        let active_id = self.tabs.active;
        let active_target = active_id.and_then(|id| {
            let tab = self.tabs.tab(id)?;
            let path = tab
                .relative_path
                .as_deref()
                .or_else(|| Some(Path::new(&tab.title)));
            SyntaxTarget::from_path(tab.id.0, tab.model_generation, path)
        });

        for (&tab_id, editor) in &self.editors {
            if Some(tab_id) != active_id {
                editor.update(cx, |ed, cx| ed.deactivate_syntax(cx));
            }
        }
        if let Some(id) = active_id
            && let Some(editor) = self.editors.get(&id)
        {
            let doc_path = self.tabs.tab(id).and_then(|tab| {
                tab.relative_path
                    .clone()
                    .or_else(|| Some(PathBuf::from(&tab.title)))
            });
            let doc_gen = self.tabs.tab(id).map_or(1, |tab| tab.model_generation);
            let path_backend = self.backend.clone();
            let ws_epoch = self.workspace_epoch;
            let doc_id = nexo_contracts::DocumentId(id.0);
            editor.update(cx, |ed, cx| {
                ed.set_document_path(doc_path.as_deref());
                ed.set_path_context(path_backend, ws_epoch, doc_id, doc_gen);
                ed.set_syntax_target(active_target, cx);
            });
        }
    }

    fn focus_active_zone(&self, window: &mut Window, cx: &App) {
        if let Some(dlg) = &self.explorer_dialog {
            if dlg.is_text_input() {
                window.focus(&self.explorer_input.read(cx).focus_handle(cx));
            } else {
                window.focus(&self.explorer_dialog_focus);
            }
            return;
        }
        if self.exit_coord.prompt.is_some() || self.switch_prompt.is_some() {
            window.focus(&self.handles.modal);
            return;
        }
        if self.palette.is_open() {
            window.focus(&self.handles.palette);
            return;
        }
        if self.state.focus_zone == FocusZone::EditorArea {
            let local_search_focused = self.local_search.open
                && (self
                    .local_find_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                    || self
                        .local_replace_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window));
            if local_search_focused {
                return;
            }
            if let Some(editor) = self.active_editor() {
                window.focus(&editor.read(cx).focus_handle);
                return;
            }
        }
        if self.state.focus_zone == FocusZone::PrimarySidebar
            && self.state.active_sidebar == SidebarView::Search
        {
            let search_focused = self
                .search_query_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self
                    .search_replace_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || self
                    .search_exclude_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
            if !search_focused {
                window.focus(&self.search_query_input.read(cx).focus_handle(cx));
            }
            return;
        }
        if self.state.focus_zone == FocusZone::PrimarySidebar
            && self.state.active_sidebar == SidebarView::Settings
        {
            window.focus(&self.settings_focus);
            return;
        }
        if self.state.focus_zone == FocusZone::BottomPanel
            && self.state.active_bottom_tab == BottomTab::Terminal
            && let Some(panel) = &self.terminal
        {
            window.focus(&panel.read(cx).focus_handle);
            return;
        }
        window.focus(self.handles.handle_for(self.state.focus_zone));
    }

    fn refresh_explorer_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        let dir_seq = self.explorer.begin_dir_refresh(&dir);
        self.explorer.loading_dir = Some(dir.clone());
        let task_dir = dir.clone();
        let task = cx
            .background_spawn(async move { fetch_directory_snapshot(backend.as_ref(), &task_dir) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) {
                    return;
                }
                match result {
                    Ok((entries, recoveries)) => {
                        if !view
                            .explorer
                            .finish_dir_refresh(&dir, dir_seq, entries, recoveries)
                        {
                            return;
                        }
                    }
                    Err(err) => {
                        if !view.explorer.fail_dir_refresh(
                            &dir,
                            dir_seq,
                            describe_service_error(&err).to_string(),
                        ) {
                            return;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_workspace_watch(&mut self, cx: &mut Context<Self>) {
        self.workspace_watch = None;
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let identity = (backend.workspace_id(), self.workspace_epoch);
        let start = cx.background_spawn(async move { backend.watch_tree() });
        self.workspace_watch = Some(cx.spawn(async move |this, cx| {
            let Some(mut watch) = start.await else { return };
            loop {
                let (returned, update) = cx
                    .background_executor()
                    .spawn(async move {
                        let update = watch();
                        (watch, update)
                    })
                    .await;
                watch = returned;
                if let Some(update) = update
                    && !this
                        .update(cx, |view, cx| {
                            if !view.is_workspace_current(identity) {
                                return false;
                            }
                            view.apply_workspace_tree_update(update, cx);
                            true
                        })
                        .unwrap_or(false)
                {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
        }));
    }

    fn apply_workspace_tree_update(&mut self, update: WorkspaceTreeUpdate, cx: &mut Context<Self>) {
        let mut dirs = self.explorer.loaded_dirs();
        if !self.explorer.has_loaded_dir(Path::new("")) {
            dirs.push(PathBuf::new());
        }
        for dir in dirs {
            if (dir.as_os_str().is_empty() || self.explorer.is_expanded(&dir))
                && update
                    .changed_parents
                    .as_ref()
                    .is_none_or(|parents| parents.contains(&dir))
            {
                self.refresh_explorer_dir(dir, cx);
            }
        }
        if let Some(files) = update.quick_open_files {
            self.quick_open_seq += 1;
            self.quick_open_files = files;
            cx.notify();
        }
    }

    fn refresh_quick_open_index(&mut self, cx: &mut Context<Self>) {
        self.quick_open_seq += 1;
        let qo_seq = self.quick_open_seq;
        let Some(backend) = self.backend.clone() else {
            self.quick_open_files.clear();
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        let task = cx.background_spawn(async move {
            collect_workspace_file_paths_checked(backend.as_ref(), 4096)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) || qo_seq != view.quick_open_seq {
                    return;
                }
                match result {
                    Ok(files) => {
                        view.quick_open_files = files;
                    }
                    Err(err) => {
                        let msg = describe_service_error(&err).to_string();
                        view.explorer.last_error = Some(msg.clone());
                        view.status_notice = Some(format!(
                            "Error al actualizar Quick Open; se conserva la instantánea previa: {msg}"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn is_path_blocked_by_explorer_mutation(&self, path: &Path) -> bool {
        self.active_explorer_mutation.as_ref().is_some_and(|m| {
            self.is_workspace_current(m.workspace)
                && locks_path_or_case_ambiguous(&m.locked_paths, path)
        })
    }

    fn mount_editor_tab(
        &mut self,
        title: String,
        relative_path: Option<PathBuf>,
        text: String,
        read_only_recovery: bool,
        focus_editor: bool,
        cx: &mut Context<Self>,
    ) -> TabId {
        self.mount_editor_tab_internal(
            title,
            relative_path,
            text,
            read_only_recovery,
            focus_editor,
            true,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn mount_editor_tab_internal(
        &mut self,
        title: String,
        relative_path: Option<PathBuf>,
        text: String,
        read_only_recovery: bool,
        focus_editor: bool,
        persist: bool,
        cx: &mut Context<Self>,
    ) -> TabId {
        let (tab_id, created) =
            self.tabs
                .open_tab(title, relative_path, Some(text.clone()), read_only_recovery);
        if created {
            let focus_handle = cx.focus_handle().tab_index(3).tab_stop(true);
            let theme = self.theme.clone();
            let doc_path = self.tabs.tab(tab_id).and_then(|tab| {
                tab.relative_path
                    .clone()
                    .or_else(|| Some(PathBuf::from(&tab.title)))
            });
            let doc_gen = self.tabs.tab(tab_id).map_or(1, |tab| tab.model_generation);
            let path_backend = self.backend.clone();
            let ws_epoch = self.workspace_epoch;
            let doc_id = nexo_contracts::DocumentId(tab_id.0);
            let editor = cx.new(|_| {
                let mut view = if read_only_recovery {
                    EditorView::new_read_only(&text, theme, focus_handle)
                } else {
                    EditorView::new(&text, theme, focus_handle)
                };
                view.set_document_path(doc_path.as_deref());
                view.set_path_context(path_backend, ws_epoch, doc_id, doc_gen);
                view
            });
            cx.observe(&editor, move |this, ed, cx| {
                let dirty = ed.read(cx).model.is_dirty();
                this.tabs.set_dirty_status(tab_id, dirty);
                if dirty && this.switch_coord.cancel_pending_save_all() {
                    this.status_notice = Some(
                        "Cambio de carpeta cancelado por edición posterior en un documento.".into(),
                    );
                }
                if dirty && this.exit_coord.save_all_pending {
                    this.exit_coord.save_all_pending = false;
                    this.status_notice =
                        Some("Salida cancelada por edición posterior en un documento.".into());
                }
                cx.notify();
            })
            .detach();
            self.editors.insert(tab_id, editor);
        }
        if focus_editor {
            self.state.focus_zone = FocusZone::EditorArea;
        }
        self.sync_active_syntax(cx);
        if persist {
            self.schedule_persist_state(cx);
        }
        cx.notify();
        tab_id
    }

    fn open_workspace_file(
        &mut self,
        rel: PathBuf,
        read_only_recovery: bool,
        focus_editor: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_path_blocked_by_explorer_mutation(&rel) {
            self.status_notice = Some(
                "Operación del explorador en curso sobre esa ruta; espera a que termine.".into(),
            );
            cx.notify();
            return;
        }
        if let Some(existing) = self.tabs.find_by_path(&rel) {
            self.tabs.activate(existing);
            self.sync_active_syntax(cx);
            if focus_editor {
                self.state.focus_zone = FocusZone::EditorArea;
            }
            self.schedule_persist_state(cx);
            cx.notify();
            return;
        }

        let Some(backend) = self.backend.clone() else {
            self.status_notice = Some("Abre primero una carpeta de workspace (Ctrl+O).".into());
            cx.notify();
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);

        if let Some(msg) = check_ambiguous_explorer_paths(&self.tabs, &rel) {
            self.status_notice = Some(msg);
            cx.notify();
            return;
        }
        let Some(open_seq) = self.tabs.begin_open(&rel) else {
            return;
        };
        let req_path = rel.clone();
        let task = cx.background_spawn(async move { backend.read(&req_path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) {
                    return;
                }
                match result {
                    Ok(opened) => {
                        if !view.tabs.finish_open(&rel, open_seq) {
                            return;
                        }
                        let title = opened
                            .relative_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| normalize_rel_display(&opened.relative_path));
                        view.explorer.last_error = None;
                        view.mount_editor_tab(
                            title,
                            Some(opened.relative_path),
                            opened.text,
                            read_only_recovery,
                            focus_editor,
                            cx,
                        );
                    }
                    Err(err) => {
                        view.tabs.cancel_pending_open(&rel);
                        let msg = describe_service_error(&err).to_string();
                        view.explorer.last_error = Some(msg.clone());
                        view.status_notice = Some(msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_tab(&mut self, tab_id: TabId, close_after: bool, cx: &mut Context<Self>) {
        if self.formatter_ui.format_on_save
            && !close_after
            && self.formatter.is_some()
            && !self.formatter_ui.is_formatting()
            && self.tabs.tab(tab_id).is_some_and(|t| {
                !t.is_read_only_recovery && {
                    let name = t
                        .relative_path
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or(&t.title);
                    FormatLanguage::from_filename(name).is_some()
                }
            })
        {
            self.request_format_tab(tab_id, true, close_after, cx);
            return;
        }
        self.save_tab_direct(tab_id, close_after, cx);
    }

    fn save_tab_direct(&mut self, tab_id: TabId, close_after: bool, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            self.status_notice = Some("No hay workspace abierto.".into());
            cx.notify();
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);

        let Some(editor) = self.editors.get(&tab_id).cloned() else {
            return;
        };
        if let Some(rel) = self.tabs.tab(tab_id).and_then(|t| t.relative_path.as_ref())
            && self.is_path_blocked_by_explorer_mutation(rel)
        {
            self.switch_coord.cancel_pending_save_all();
            self.exit_coord.save_all_pending = false;
            self.status_notice =
                Some("Hay una mutación del explorador en curso sobre ese archivo.".into());
            cx.notify();
            return;
        }
        let req = match editor.read_with(cx, |ed, _| {
            self.tabs.begin_save(tab_id, &ed.model, close_after)
        }) {
            Ok(req) => req,
            Err(msg) => {
                self.switch_coord.cancel_pending_save_all();
                self.exit_coord.save_all_pending = false;
                self.status_notice = Some(msg.into());
                cx.notify();
                return;
            }
        };
        self.status_notice = Some(format!(
            "Guardando {} (rev {})…",
            normalize_rel_display(&req.relative_path),
            req.expected_revision.0
        ));
        cx.notify();

        let save_path = req.relative_path.clone();
        let baseline = req.baseline_text.clone();
        let sent_text = req.sent_text.clone();
        let task =
            cx.background_spawn(async move { backend.save(&save_path, &baseline, sent_text) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) {
                    return;
                }
                let effect = if let Some(ed_entity) = view.editors.get(&req.tab_id).cloned() {
                    ed_entity.update(cx, |ed, cx| {
                        let eff = view.tabs.complete_save(&req, result, Some(&mut ed.model));
                        cx.notify();
                        eff
                    })
                } else {
                    view.tabs.complete_save(&req, result, None)
                };
                match effect {
                    SaveCompletionEffect::IgnoredStale => return,
                    SaveCompletionEffect::SavedClean {
                        close_tab,
                        recovery,
                    } => {
                        let rec_display = normalize_rel_display(&recovery);
                        view.status_notice = Some(format!("Guardado · respaldo: {rec_display}"));
                        let parent = req
                            .relative_path
                            .parent()
                            .unwrap_or(Path::new(""))
                            .to_path_buf();
                        view.refresh_explorer_dir(parent, cx);
                        if close_tab {
                            view.force_close_tab(req.tab_id, cx);
                            view.advance_pending_workspace_switch(cx);
                            view.advance_pending_exit_save_all(cx);
                            return;
                        }
                        view.advance_pending_workspace_switch(cx);
                        view.advance_pending_exit_save_all(cx);
                    }
                    SaveCompletionEffect::SavedWithSubsequentEdits { recovery } => {
                        let rec_display = normalize_rel_display(&recovery);
                        view.switch_coord.cancel_pending_save_all();
                        view.exit_coord.save_all_pending = false;
                        view.status_notice = Some(format!(
                            "Guardada rev {}; hay cambios posteriores sin guardar · respaldo: {rec_display}",
                            req.expected_revision.0
                        ));
                        let parent = req
                            .relative_path
                            .parent()
                            .unwrap_or(Path::new(""))
                            .to_path_buf();
                        view.refresh_explorer_dir(parent, cx);
                    }
                    SaveCompletionEffect::Failed { cause, recovery } => {
                        view.switch_coord.cancel_pending_save_all();
                        view.exit_coord.save_all_pending = false;
                        let has_recovery = recovery.is_some();
                        view.status_notice = Some(match recovery {
                            Some(rec) => format!(
                                "Error al guardar · recuperación: {}",
                                normalize_rel_display(&rec)
                            ),
                            None => describe_service_error(&cause).to_string(),
                        });
                        if has_recovery {
                            let parent = req
                                .relative_path
                                .parent()
                                .unwrap_or(Path::new(""))
                                .to_path_buf();
                            view.refresh_explorer_dir(parent, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_tab_from_disk(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);

        let Some(editor) = self.editors.get(&tab_id).cloned() else {
            return;
        };
        if let Some(rel) = self.tabs.tab(tab_id).and_then(|t| t.relative_path.as_ref())
            && self.is_path_blocked_by_explorer_mutation(rel)
        {
            self.status_notice =
                Some("Hay una mutación del explorador en curso sobre ese archivo.".into());
            cx.notify();
            return;
        }
        let req = match editor.read_with(cx, |ed, _| self.tabs.begin_reload(tab_id, &ed.model)) {
            Ok(req) => req,
            Err(msg) => {
                self.status_notice = Some(msg.into());
                cx.notify();
                return;
            }
        };
        let req_path = req.relative_path.clone();
        let task = cx.background_spawn(async move { backend.read(&req_path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) {
                    return;
                }
                let effect = if let Some(ed_entity) = view.editors.get(&req.tab_id).cloned() {
                    ed_entity.update(cx, |ed, cx| {
                        let eff = view.tabs.complete_reload(&req, result, Some(&mut ed.model));
                        cx.notify();
                        eff
                    })
                } else {
                    view.tabs.complete_reload(&req, result, None)
                };
                match effect {
                    ReloadCompletionEffect::IgnoredStale => return,
                    ReloadCompletionEffect::ReplacedBuffer { .. } => {
                        view.sync_active_syntax(cx);
                        view.status_notice = Some("Archivo recargado desde disco.".into());
                    }
                    ReloadCompletionEffect::PreservedLocalEditsOnRevisionChange => {
                        view.status_notice = Some(
                            "Se conservaron tus ediciones recientes frente a la recarga.".into(),
                        );
                    }
                    ReloadCompletionEffect::Failed { cause } => {
                        view.status_notice = Some(describe_service_error(&cause).to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn request_close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(rel) = self.tabs.tab(tab_id).and_then(|t| t.relative_path.clone()) {
            self.tabs.cancel_pending_open(&rel);
        }
        let dirty = self
            .editors
            .get(&tab_id)
            .is_some_and(|ed| ed.read(cx).model.is_dirty());
        if self.tabs.request_close(tab_id, dirty) {
            self.editors.remove(&tab_id);
            self.sync_active_syntax(cx);
            self.schedule_persist_state(cx);
        }
        cx.notify();
    }

    fn force_close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(rel) = self.tabs.tab(tab_id).and_then(|t| t.relative_path.clone()) {
            self.tabs.cancel_pending_open(&rel);
        }
        self.tabs.force_close(tab_id);
        self.editors.remove(&tab_id);
        self.sync_active_syntax(cx);
        self.schedule_persist_state(cx);
        cx.notify();
    }

    fn close_other_tabs(&mut self, keep_id: TabId, cx: &mut Context<Self>) {
        let others: Vec<TabId> = self
            .tabs
            .tabs
            .iter()
            .filter(|t| t.id != keep_id)
            .map(|t| t.id)
            .collect();
        let mut closed_any = false;
        for id in others {
            let dirty = self
                .editors
                .get(&id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty());
            let saving = self.tabs.tab(id).is_some_and(|t| t.is_saving);
            if !dirty && !saving {
                self.tabs.force_close(id);
                self.editors.remove(&id);
                closed_any = true;
            } else {
                self.tabs.request_close(id, dirty);
                break;
            }
        }
        self.sync_active_syntax(cx);
        if closed_any {
            self.schedule_persist_state(cx);
        }
        cx.notify();
    }

    fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_welcome_file = None;
        self.context_menu = None;
        self.palette.close();
        if self.open_workspace_cb.is_none() {
            self.status_notice = Some(
                "Modo demostración: ejecuta el binario de producción para abrir carpetas reales."
                    .into(),
            );
            self.focus_active_zone(window, cx);
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Abrir carpeta de workspace".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.request_switch_workspace(chosen, cx);
            });
        })
        .detach();
    }

    fn open_welcome_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        if self.backend.is_some() {
            self.open_palette(PaletteMode::QuickOpen, window, cx);
            return;
        }
        self.palette.close();
        if self.open_workspace_cb.is_none() {
            self.status_notice = Some(
                "Modo demostración: ejecuta el binario de producción para abrir archivos locales."
                    .into(),
            );
            self.focus_active_zone(window, cx);
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Abrir archivo local".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let (Some(parent), Some(name)) = (chosen.parent(), chosen.file_name()) else {
                return;
            };
            let parent_dir = parent.to_path_buf();
            let rel = PathBuf::from(name);
            let _ = this.update(cx, |view, cx| {
                view.pending_welcome_file = Some(rel);
                view.request_switch_workspace(parent_dir, cx);
            });
        })
        .detach();
    }

    fn create_file_from_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        if self.backend.is_some() {
            let parent = self.explorer.target_parent_for_create();
            self.open_explorer_create_dialog(parent, false, window, cx);
            return;
        }
        self.status_notice =
            Some("Abre primero una carpeta de proyecto (Ctrl+O) para crear archivos.".into());
        self.open_folder_dialog(window, cx);
    }

    fn open_settings_from_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.state.active_sidebar = SidebarView::Settings;
        self.state.user_primary_open = true;
        self.state.focus_zone = FocusZone::PrimarySidebar;
        self.status_notice = Some(
            "Configuración abierta en el panel lateral. Usa Ctrl+Shift+T para alternar tema."
                .into(),
        );
        self.focus_active_zone(window, cx);
        cx.notify();
    }

    fn refresh_recent_workspaces(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.recent_workspaces.clone() else {
            return;
        };
        let seq = self.recent_state.begin_request();
        let task = cx.background_spawn(async move {
            fetch_recent_workspaces(service.as_ref()).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.recent_state.accept_result(seq, res) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn forget_recent_entry(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(service) = self.recent_workspaces.clone() else {
            return;
        };
        let seq = self.recent_state.begin_request();
        let task = cx.background_spawn(async move {
            forget_recent_workspace(service.as_ref(), &path).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.recent_state.accept_result(seq, res) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_recent_workspace(&mut self, item: &RecentWorkspaceItem, cx: &mut Context<Self>) {
        if !item.available {
            let msg = format!(
                "La carpeta reciente '{}' ya no está disponible en disco. Puedes quitarla de la lista.",
                item.display_path
            );
            self.welcome_open_error = Some(msg.clone());
            self.status_notice = Some(msg);
            cx.notify();
            return;
        }
        self.welcome_open_error = None;
        self.request_switch_workspace(item.path.clone(), cx);
    }

    fn render_recent_workspaces_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        if self.recent_workspaces.is_none() {
            return div()
                .text_size(px(11.))
                .text_color(t.fg_muted.to_gpui())
                .child("Ejecuta el binario de escritorio para consultar el historial reciente.")
                .into_any_element();
        }
        if let Some(err) = &self.recent_state.error {
            return div()
                .text_size(px(11.))
                .text_color(t.status_danger.to_gpui())
                .child(format!("Error al leer recientes: {err}"))
                .into_any_element();
        }
        if self.recent_state.loading && self.recent_state.items.is_empty() {
            return div()
                .text_size(px(11.))
                .text_color(t.fg_muted.to_gpui())
                .child("Cargando proyectos recientes…")
                .into_any_element();
        }
        if self.recent_state.items.is_empty() {
            return div()
                .text_size(px(11.))
                .text_color(t.fg_muted.to_gpui())
                .child("Todavía no has abierto carpetas recientes.")
                .into_any_element();
        }

        let mut list = div()
            .id("welcome-recent-scroll")
            .max_h(px(180.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.));

        for (idx, item) in self.recent_state.items.iter().enumerate() {
            let selected = self.recent_state.selected_idx == idx;
            let item_open = item.clone();
            let path_forget = item.path.clone();
            list = list.child(
                div()
                    .id(("recent-ws-item", idx))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .cursor_pointer()
                    .bg(if selected {
                        t.bg_selection.to_gpui()
                    } else {
                        t.bg_subtle.to_gpui()
                    })
                    .border_1()
                    .border_color(if selected {
                        t.accent_primary.to_gpui()
                    } else {
                        t.border_subtle.to_gpui()
                    })
                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.recent_state.selected_idx = idx;
                            this.open_recent_workspace(&item_open, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(if item.available {
                                                t.fg_primary.to_gpui()
                                            } else {
                                                t.status_warning.to_gpui()
                                            })
                                            .child(item.name.clone()),
                                    )
                                    .when(!item.available, |row| {
                                        row.child(
                                            div()
                                                .px(px(4.))
                                                .rounded(px(3.))
                                                .bg(t.bg_canvas.to_gpui())
                                                .text_size(px(10.))
                                                .text_color(t.status_warning.to_gpui())
                                                .child("No disponible"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.))
                                    .text_color(t.fg_muted.to_gpui())
                                    .child(item.display_path.clone()),
                            ),
                    )
                    .child(self.render_small_button(
                        ("recent-ws-forget", idx),
                        "Quitar",
                        false,
                        false,
                        cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            cx.stop_propagation();
                            this.forget_recent_entry(path_forget.clone(), cx);
                        }),
                    )),
            );
        }

        list.into_any_element()
    }

    fn inspect_editor_map(
        editors: &HashMap<TabId, Entity<EditorView>>,
        tab_id: TabId,
        cx: &App,
    ) -> (Revision, bool) {
        editors
            .get(&tab_id)
            .map(|ed| {
                let model = &ed.read(cx).model;
                (model.revision(), model.is_dirty())
            })
            .unwrap_or((Revision(0), false))
    }

    fn request_switch_workspace(&mut self, target_dir: PathBuf, cx: &mut Context<Self>) {
        if self.active_explorer_mutation.is_some() {
            self.status_notice = Some(
                "Hay una mutación del explorador en curso; espera a que finalice antes de cambiar de carpeta."
                    .into(),
            );
            cx.notify();
            return;
        }
        let (dirty_titles, _dirty_ids, saving_ids) = collect_unsaved_for_switch(&self.tabs, |id| {
            self.editors
                .get(&id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty())
        });
        if !dirty_titles.is_empty() || !saving_ids.is_empty() {
            self.switch_prompt = Some(WorkspaceSwitchPrompt {
                target_dir,
                dirty_titles,
                saving_tabs: saving_ids,
            });
            cx.notify();
            return;
        }
        self.begin_load_workspace(target_dir, false, cx);
    }

    fn begin_save_all_and_switch(&mut self, target_dir: PathBuf, cx: &mut Context<Self>) {
        self.switch_prompt = None;
        let (_dirty_titles, dirty_ids, saving_ids) = collect_unsaved_for_switch(&self.tabs, |id| {
            self.editors
                .get(&id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty())
        });
        if self.active_explorer_mutation.is_some()
            || !saving_ids.is_empty()
            || self.tabs.tabs.iter().any(|t| t.active_reload_seq.is_some())
        {
            self.status_notice = Some(
                "Hay operaciones de disco en curso; espera a que finalicen antes de cambiar."
                    .into(),
            );
            cx.notify();
            return;
        }
        if dirty_ids.is_empty() {
            self.begin_load_workspace(target_dir, false, cx);
            return;
        }
        self.switch_coord.begin_save_all(target_dir);
        for tab_id in dirty_ids {
            if self.switch_coord.pending_save_all_target.is_none() {
                break;
            }
            self.save_tab(tab_id, false, cx);
        }
    }

    fn advance_pending_workspace_switch(&mut self, cx: &mut Context<Self>) {
        let editors = &self.editors;
        let res = self
            .switch_coord
            .evaluate_save_all_progress(&self.tabs, |id| Self::inspect_editor_map(editors, id, cx));
        match res {
            Ok(Some(target)) => self.begin_load_workspace(target, false, cx),
            Ok(None) => {}
            Err(reason) => {
                self.status_notice = Some(reason.into());
                cx.notify();
            }
        }
    }

    fn begin_load_workspace(
        &mut self,
        target_dir: PathBuf,
        discard_authorized: bool,
        cx: &mut Context<Self>,
    ) {
        if self.active_explorer_mutation.is_some() {
            self.status_notice = Some(
                "Hay una mutación del explorador en curso; espera a que finalice antes de cambiar de carpeta."
                    .into(),
            );
            cx.notify();
            return;
        }
        let Some(cb) = self.open_workspace_cb.clone() else {
            self.status_notice = Some("No hay adaptador de sistema de archivos conectado.".into());
            cx.notify();
            return;
        };
        self.switch_prompt = None;
        let runtime = self.runtime_snapshot();
        let editors = &self.editors;
        let seq = self.switch_coord.start_open(
            target_dir.clone(),
            runtime,
            discard_authorized,
            &self.tabs,
            |id| Self::inspect_editor_map(editors, id, cx),
        );
        self.status_notice = Some(format!("Abriendo carpeta {}…", target_dir.display()));
        cx.notify();

        let queue = self.persist_queue.clone();
        let task = cx.background_spawn(async move {
            match queue.flush_with_timeout(Duration::from_secs(2)) {
                PersistDrainOutcome::Completed { .. } => cb(&target_dir),
                PersistDrainOutcome::TimedOut => {
                    Err("Tiempo de espera agotado al drenar la sesión previa.".into())
                }
                PersistDrainOutcome::WorkerStopped => {
                    Err("El escritor de sesión se detuvo antes de abrir la carpeta.".into())
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                let runtime = view.runtime_snapshot();
                let editors = &view.editors;
                let Some((checked_target, validation)) =
                    view.switch_coord
                        .finish_open(seq, runtime, &view.tabs, |id| {
                            Self::inspect_editor_map(editors, id, cx)
                        })
                else {
                    return;
                };
                match result {
                    Ok(loaded) => match validation {
                        SwitchValidationResult::Valid => view.apply_loaded_workspace(loaded, cx),
                        SwitchValidationResult::Invalidated { reason } => {
                            view.pending_welcome_file = None;
                            view.welcome_open_error = Some(reason.into());
                            view.status_notice = Some(reason.into());
                            let (dirty_titles, _dirty_ids, saving_ids) =
                                collect_unsaved_for_switch(&view.tabs, |id| {
                                    view.editors
                                        .get(&id)
                                        .is_some_and(|ed| ed.read(cx).model.is_dirty())
                                });
                            if !dirty_titles.is_empty() || !saving_ids.is_empty() {
                                view.switch_prompt = Some(WorkspaceSwitchPrompt {
                                    target_dir: checked_target,
                                    dirty_titles,
                                    saving_tabs: saving_ids,
                                });
                            }
                            cx.notify();
                        }
                    },
                    Err(err) => {
                        view.pending_welcome_file = None;
                        let msg = format!("No se pudo abrir la carpeta: {err}");
                        view.welcome_open_error = Some(msg.clone());
                        view.status_notice = Some(msg);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn apply_loaded_workspace(&mut self, loaded: LoadedWorkspaceLaunch, cx: &mut Context<Self>) {
        if let Some(panel) = &self.terminal {
            // A session keeps its original cwd. Never silently retarget or
            // terminate a running shell when a different folder is accepted.
            panel.update(cx, |view, cx| {
                view.set_working_directory(Some(loaded.canonical_root.clone()), cx);
            });
        }
        self.workspace_epoch += 1;
        self.explorer_op_seq += 1;
        self.active_explorer_mutation = None;
        self.explorer_dialog = None;
        self.welcome_open_error = None;
        let ws_name = loaded.backend.workspace_name().to_string();
        let ws_id = loaded.backend.workspace_id();
        self.backend = Some(loaded.backend);
        self.workspace_root = Some(loaded.canonical_root.clone());
        self.formatter_ui.cancel_for_workspace_switch();
        self.cancel_live_server_on_switch(cx);
        self.persist_state_cb = loaded.on_persist_state;
        self.tabs = TabManager::new();
        self.editors.clear();
        self.context_menu = None;
        self.switch_prompt = None;
        self.switch_coord.cancel_pending_save_all();
        self.palette.close();
        self.quick_open_files.clear();
        self.search
            .reset_for_workspace(Some((ws_id, self.workspace_epoch)));
        self.local_search = LocalSearchState::default();
        self.explorer = ExplorerState::new(ws_name.clone());
        self.status_notice = Some(format!("Workspace activo: {ws_name} (id={})", ws_id.0));
        if self
            .terminal
            .as_ref()
            .is_some_and(|panel| panel.read(cx).manager.session_count() > 0)
        {
            self.status_notice = Some(format!(
                "Workspace activo: {ws_name}. Las terminales abiertas conservan su directorio."
            ));
        }

        self.apply_restored_state(&loaded.restored, true, cx);
        if let Some(on_accepted) = &self.on_workspace_accepted {
            on_accepted(loaded.canonical_root);
        }
        if self.recent_workspaces.is_some() {
            self.refresh_recent_workspaces(cx);
        }
        if let Some(rel) = self.pending_welcome_file.take() {
            self.open_workspace_file(rel, false, true, cx);
        }
        self.refresh_explorer_dir(PathBuf::new(), cx);
        self.refresh_quick_open_index(cx);
        self.start_workspace_watch(cx);
        log::info!(
            target: "nexo_shell",
            "workspace_switched id={} epoch={} name={}",
            ws_id.0,
            self.workspace_epoch,
            ws_name
        );
        cx.notify();
    }

    fn open_palette(&mut self, mode: PaletteMode, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.palette.open(mode);
        if mode == PaletteMode::QuickOpen
            && self.backend.is_some()
            && self.quick_open_files.is_empty()
        {
            self.refresh_quick_open_index(cx);
        }
        window.focus(&self.handles.palette);
        cx.notify();
    }

    fn execute_command(&mut self, cmd: IdeCommandId, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.close();
        match cmd {
            IdeCommandId::OpenFolder => {
                self.open_folder_dialog(window, cx);
                return;
            }
            IdeCommandId::SaveActiveFile => {
                if let Some(id) = self.tabs.active {
                    self.save_tab(id, false, cx);
                } else {
                    self.status_notice = Some("No hay documento activo para guardar.".into());
                }
            }
            IdeCommandId::CloseActiveTab => {
                if let Some(id) = self.tabs.active {
                    self.request_close_tab(id, cx);
                }
            }
            IdeCommandId::ReloadActiveFile => {
                if let Some(id) = self.tabs.active {
                    self.reload_tab_from_disk(id, cx);
                }
            }
            IdeCommandId::QuickOpen => {
                self.open_palette(PaletteMode::QuickOpen, window, cx);
                return;
            }
            IdeCommandId::RefreshExplorer => {
                self.refresh_explorer_dir(PathBuf::new(), cx);
                self.refresh_quick_open_index(cx);
            }
            IdeCommandId::ToggleRecoveryList => {
                self.explorer.show_recovery = !self.explorer.show_recovery;
                self.state.active_sidebar = SidebarView::Explorer;
                self.state.user_primary_open = true;
            }
            IdeCommandId::TogglePrimarySidebar => self.state.toggle_primary_sidebar(),
            IdeCommandId::ToggleBottomPanel => self.state.toggle_bottom_panel(),
            IdeCommandId::ToggleSecondarySidebar => self.state.toggle_secondary_sidebar(),
            IdeCommandId::ResetSplitters => {
                self.state.reset_splitter(SplitterTarget::PrimarySidebar);
                self.state.reset_splitter(SplitterTarget::SecondarySidebar);
                self.state.reset_splitter(SplitterTarget::BottomPanel);
                self.status_notice = Some("Divisores restablecidos.".into());
            }
            IdeCommandId::FocusNextZone => {
                self.state.cycle_focus(true);
            }
            IdeCommandId::NextDocumentTab => {
                if self.tabs.cycle_tab(true).is_some() {
                    self.sync_active_syntax(cx);
                    self.schedule_persist_state(cx);
                }
            }
            IdeCommandId::PrevDocumentTab => {
                if self.tabs.cycle_tab(false).is_some() {
                    self.sync_active_syntax(cx);
                    self.schedule_persist_state(cx);
                }
            }
            IdeCommandId::CycleTheme => self.cycle_theme(cx),
            IdeCommandId::SetTheme(theme_id) => self.apply_theme_id(theme_id, true, cx),
            IdeCommandId::NextConflictTab => self.focus_next_alert_tab(window, cx),
            IdeCommandId::FormatDocument => {
                if let Some(id) = self.tabs.active {
                    self.request_format_tab(id, false, false, cx);
                } else {
                    self.status_notice = Some("No hay pestaña activa para formatear.".into());
                }
            }
            IdeCommandId::CycleFormatProvider => {
                let next = self.formatter_ui.toggle_provider();
                self.status_notice = Some(format!(
                    "Proveedor de formato activo: {}.",
                    provider_label(next)
                ));
            }
            IdeCommandId::ToggleFormatOnSave => {
                self.formatter_ui.format_on_save = !self.formatter_ui.format_on_save;
                self.status_notice = Some(if self.formatter_ui.format_on_save {
                    "Format on Save activado.".into()
                } else {
                    "Format on Save desactivado.".into()
                });
            }
            IdeCommandId::LiveServerToggle => self.toggle_live_server(cx),
            IdeCommandId::LiveServerStop => self.stop_live_server(cx),
            IdeCommandId::LiveServerOpenBrowser => self.open_live_server_in_browser(cx),
        }
        self.focus_active_zone(window, cx);
        cx.notify();
    }

    fn focus_next_alert_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(alert_id) = self.tabs.tabs.iter().find_map(|tab| {
            matches!(
                tab.sync_state,
                DocumentSyncState::ExternalConflict { .. } | DocumentSyncState::SaveFailed { .. }
            )
            .then_some(tab.id)
        }) {
            self.tabs.activate(alert_id);
            self.sync_active_syntax(cx);
            self.state.focus_zone = FocusZone::EditorArea;
            self.schedule_persist_state(cx);
            self.focus_active_zone(window, cx);
        } else {
            self.status_notice = Some("Sin conflictos ni errores de guardado pendientes.".into());
        }
        cx.notify();
    }

    fn on_toggle_primary(
        &mut self,
        _: &TogglePrimarySidebar,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.toggle_primary_sidebar();
        self.focus_active_zone(w, cx);
        log::info!(
            target: "nexo_shell",
            "toggle_primary open={} focus={:?}",
            self.state.effective_primary_open(),
            self.state.focus_zone
        );
        cx.notify();
    }

    fn on_toggle_bottom(&mut self, _: &ToggleBottomPanel, w: &mut Window, cx: &mut Context<Self>) {
        self.state.toggle_bottom_panel();
        self.focus_active_zone(w, cx);
        log::info!(
            target: "nexo_shell",
            "toggle_bottom open={} focus={:?}",
            self.state.effective_bottom_open(),
            self.state.focus_zone
        );
        cx.notify();
    }

    fn on_toggle_secondary(
        &mut self,
        _: &ToggleSecondarySidebar,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.toggle_secondary_sidebar();
        self.focus_active_zone(w, cx);
        log::info!(
            target: "nexo_shell",
            "toggle_secondary open={} focus={:?}",
            self.state.effective_secondary_open(),
            self.state.focus_zone
        );
        cx.notify();
    }

    fn on_resize_primary_grow(
        &mut self,
        _: &ResizePrimaryGrow,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.effective_primary_open() {
            let next = self.state.primary_width + 24.0;
            self.state
                .resize_splitter(SplitterTarget::PrimarySidebar, next);
            cx.notify();
        }
    }

    fn on_resize_primary_shrink(
        &mut self,
        _: &ResizePrimaryShrink,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.effective_primary_open() {
            let next = self.state.primary_width - 24.0;
            self.state
                .resize_splitter(SplitterTarget::PrimarySidebar, next);
            cx.notify();
        }
    }

    fn on_resize_bottom_grow(
        &mut self,
        _: &ResizeBottomGrow,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.effective_bottom_open() {
            let next = self.state.bottom_height + 24.0;
            self.state
                .resize_splitter(SplitterTarget::BottomPanel, next);
            cx.notify();
        }
    }

    fn on_resize_bottom_shrink(
        &mut self,
        _: &ResizeBottomShrink,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.effective_bottom_open() {
            let next = self.state.bottom_height - 24.0;
            self.state
                .resize_splitter(SplitterTarget::BottomPanel, next);
            cx.notify();
        }
    }

    fn on_reset_splitters(&mut self, _: &ResetSplitters, _: &mut Window, cx: &mut Context<Self>) {
        self.state.reset_splitter(SplitterTarget::PrimarySidebar);
        self.state.reset_splitter(SplitterTarget::SecondarySidebar);
        self.state.reset_splitter(SplitterTarget::BottomPanel);
        self.status_notice = Some("Divisores restablecidos.".into());
        cx.notify();
    }

    fn on_toggle_live_server(
        &mut self,
        _: &ToggleLiveServer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_live_server(cx);
    }

    fn on_open_live_server_browser(
        &mut self,
        _: &OpenLiveServerBrowser,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_live_server_in_browser(cx);
    }

    fn on_focus_next_zone(&mut self, _: &FocusNextZone, w: &mut Window, cx: &mut Context<Self>) {
        let next = self.state.cycle_focus(true);
        self.focus_active_zone(w, cx);
        log::info!(target: "nexo_shell", "focus_next zone={:?}", next);
        cx.notify();
    }

    fn on_focus_prev_zone(&mut self, _: &FocusPrevZone, w: &mut Window, cx: &mut Context<Self>) {
        let prev = self.state.cycle_focus(false);
        self.focus_active_zone(w, cx);
        log::info!(target: "nexo_shell", "focus_prev zone={:?}", prev);
        cx.notify();
    }

    fn on_tab_next(&mut self, _: &TabNext, w: &mut Window, cx: &mut Context<Self>) {
        w.focus_next();
        cx.notify();
    }

    fn on_tab_prev(&mut self, _: &TabPrev, w: &mut Window, cx: &mut Context<Self>) {
        w.focus_prev();
        cx.notify();
    }

    fn on_cycle_theme(&mut self, _: &CycleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.cycle_theme(cx);
    }

    fn on_open_folder(&mut self, _: &OpenFolder, w: &mut Window, cx: &mut Context<Self>) {
        self.open_folder_dialog(w, cx);
    }

    fn on_open_quick_open(&mut self, _: &OpenQuickOpen, w: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(PaletteMode::QuickOpen, w, cx);
    }

    fn on_open_command_palette(
        &mut self,
        _: &OpenCommandPalette,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(PaletteMode::CommandPalette, w, cx);
    }

    fn on_open_global_search(
        &mut self,
        _: &OpenGlobalSearch,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_global_search_panel(w, cx);
    }

    fn on_open_local_find(&mut self, _: &OpenLocalFind, w: &mut Window, cx: &mut Context<Self>) {
        self.open_local_find_bar(false, w, cx);
    }

    fn on_open_local_replace(
        &mut self,
        _: &OpenLocalReplace,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_local_find_bar(true, w, cx);
    }

    fn on_find_next_match(&mut self, _: &FindNextMatch, _: &mut Window, cx: &mut Context<Self>) {
        if self.local_search.open {
            self.step_local_search(true, cx);
        }
    }

    fn on_find_prev_match(&mut self, _: &FindPrevMatch, _: &mut Window, cx: &mut Context<Self>) {
        if self.local_search.open {
            self.step_local_search(false, cx);
        }
    }

    fn on_reload_active(&mut self, _: &ReloadActiveFile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active {
            self.reload_tab_from_disk(id, cx);
        }
    }

    fn on_save_active(&mut self, _: &SaveActiveFile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active {
            self.save_tab(id, false, cx);
        }
    }

    fn on_format_document(&mut self, _: &FormatDocument, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active {
            self.request_format_tab(id, false, false, cx);
        } else {
            self.status_notice =
                Some("Abre un archivo HTML, Angular, CSS, JS o TS para formatear.".into());
            cx.notify();
        }
    }

    fn on_close_active_tab(&mut self, _: &CloseActiveTab, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active {
            self.request_close_tab(id, cx);
        }
    }

    fn on_next_doc_tab(&mut self, _: &NextDocumentTab, w: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.cycle_tab(true).is_some() {
            self.sync_active_syntax(cx);
            self.schedule_persist_state(cx);
            self.focus_active_zone(w, cx);
            cx.notify();
        }
    }

    fn on_prev_doc_tab(&mut self, _: &PrevDocumentTab, w: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.cycle_tab(false).is_some() {
            self.sync_active_syntax(cx);
            self.schedule_persist_state(cx);
            self.focus_active_zone(w, cx);
            cx.notify();
        }
    }

    fn on_escape_overlay(&mut self, _: &EscapeOverlay, w: &mut Window, cx: &mut Context<Self>) {
        let mut closed = false;
        if self.palette.is_open() {
            self.palette.close();
            closed = true;
        }
        if self.context_menu.take().is_some() {
            closed = true;
        }
        if let Some(dlg) = &self.explorer_dialog
            && !dlg.busy
        {
            self.explorer_dialog = None;
            closed = true;
        }
        if self.tabs.close_prompt.is_some() {
            self.tabs.cancel_close_prompt();
            closed = true;
        }
        if self.switch_prompt.take().is_some() {
            closed = true;
        }
        if self.exit_coord.prompt.take().is_some() {
            self.exit_coord.save_all_pending = false;
            closed = true;
        }
        if let Some(modal) = &self.formatter_ui.approval_modal
            && !matches!(
                modal.stage,
                FormatterApprovalStage::Inspecting | FormatterApprovalStage::Approving
            )
        {
            self.formatter_ui.approval_modal = None;
            closed = true;
        }
        if !closed
            && let Some(editor) = self.active_editor().cloned()
            && editor.update(cx, |ed, cx| ed.dismiss_path_completion_if_open(cx))
        {
            return;
        }
        if !closed && self.local_search.open {
            self.local_search.open = false;
            self.state.focus_zone = FocusZone::EditorArea;
            if let Some(editor) = self.active_editor() {
                w.focus(&editor.read(cx).focus_handle);
            }
            cx.notify();
            return;
        }
        if closed {
            self.focus_active_zone(w, cx);
            cx.notify();
        } else if self.state.focus_zone != FocusZone::EditorArea {
            self.state.focus_zone = FocusZone::EditorArea;
            self.focus_active_zone(w, cx);
            cx.notify();
        }
    }

    fn on_tree_up(&mut self, _: &TreeUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection(-1);
            cx.notify();
        }
    }

    fn on_tree_down(&mut self, _: &TreeDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection(1);
            cx.notify();
        }
    }

    fn on_tree_home(&mut self, _: &TreeHome, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection_edge(false);
            cx.notify();
        }
    }

    fn on_tree_end(&mut self, _: &TreeEnd, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection_edge(true);
            cx.notify();
        }
    }

    fn on_tree_left(&mut self, _: &TreeLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar != SidebarView::Explorer {
            return;
        }
        if let Some(row) = self.explorer.selected_row().cloned() {
            if row.kind == WorkspaceEntryKind::Directory && row.expanded {
                self.explorer.collapse_dir(&row.relative_path);
            } else if let Some(parent) = row.relative_path.parent()
                && !parent.as_os_str().is_empty()
            {
                self.explorer.selected_path = Some(parent.to_path_buf());
            }
            cx.notify();
        }
    }

    fn on_tree_right(&mut self, _: &TreeRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar != SidebarView::Explorer {
            return;
        }
        if let Some(row) = self.explorer.selected_row().cloned()
            && row.kind == WorkspaceEntryKind::Directory
        {
            self.explorer.expand_dir(&row.relative_path);
            if !self.explorer.has_loaded_dir(&row.relative_path) {
                self.refresh_explorer_dir(row.relative_path, cx);
            }
            cx.notify();
        }
    }

    fn on_tree_open(&mut self, _: &TreeOpen, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar != SidebarView::Explorer {
            return;
        }
        if let Some(row) = self.explorer.selected_row().cloned() {
            self.activate_explorer_row(row.relative_path, row.kind, cx);
        }
    }

    fn activate_explorer_row(
        &mut self,
        path: PathBuf,
        kind: WorkspaceEntryKind,
        cx: &mut Context<Self>,
    ) {
        self.explorer.selected_path = Some(path.clone());
        match kind {
            WorkspaceEntryKind::Directory => {
                let expanded = self.explorer.toggle_dir(&path);
                if expanded && !self.explorer.has_loaded_dir(&path) {
                    self.refresh_explorer_dir(path, cx);
                } else {
                    cx.notify();
                }
            }
            WorkspaceEntryKind::File | WorkspaceEntryKind::Symlink | WorkspaceEntryKind::Other => {
                self.open_workspace_file(path, false, true, cx);
            }
        }
    }

    fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        self.apply_theme_id(self.state.theme_id.next(), true, cx);
    }

    fn on_splitter_down(
        &mut self,
        target: SplitterTarget,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if ev.click_count >= 2 {
            self.state.reset_splitter(target);
            self.dragging = None;
            log::info!(target: "nexo_shell", "splitter_reset target={:?}", target);
            cx.notify();
            return;
        }
        let (coord, start_size) = match target {
            SplitterTarget::PrimarySidebar => (f32::from(ev.position.x), self.state.primary_width),
            SplitterTarget::SecondarySidebar => {
                (f32::from(ev.position.x), self.state.secondary_width)
            }
            SplitterTarget::BottomPanel => (f32::from(ev.position.y), self.state.bottom_height),
        };
        self.dragging = Some(DragSplitter {
            target,
            start_coord: coord,
            start_size,
        });
        cx.notify();
    }

    fn on_root_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.dragging else {
            return;
        };
        let next = match drag.target {
            SplitterTarget::PrimarySidebar => {
                drag.start_size + (f32::from(ev.position.x) - drag.start_coord)
            }
            SplitterTarget::SecondarySidebar => {
                drag.start_size - (f32::from(ev.position.x) - drag.start_coord)
            }
            SplitterTarget::BottomPanel => {
                drag.start_size - (f32::from(ev.position.y) - drag.start_coord)
            }
        };
        self.state.resize_splitter(drag.target, next);
        cx.notify();
    }

    fn on_root_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.dragging.take() {
            log::info!(
                target: "nexo_shell",
                "splitter_drag_end target={:?} primary={:.0} secondary={:.0} bottom={:.0}",
                drag.target,
                self.state.primary_width,
                self.state.secondary_width,
                self.state.bottom_height
            );
            cx.notify();
        }
    }

    fn zone_frame(&self, zone: FocusZone, base: Stateful<Div>) -> Stateful<Div> {
        let t = &self.theme.tokens;
        let is_active = self.state.focus_zone == zone;
        if is_active {
            base.border_2().border_color(t.border_focus.to_gpui())
        } else {
            base.border_1().border_color(t.border_subtle.to_gpui())
        }
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let primary_open = self.state.effective_primary_open();
        let bottom_open = self.state.effective_bottom_open();
        let secondary_open = self.state.effective_secondary_open();

        div()
            .id("title-bar")
            .h(px(TITLE_BAR_HEIGHT))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(12.))
            .bg(t.bg_surface.to_gpui())
            .border_b_1()
            .border_color(t.border_subtle.to_gpui())
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        svg()
                            .path("icons/nexo-mark.svg")
                            .size(px(18.))
                            .text_color(t.accent_primary.to_gpui()),
                    )
                    .child(div().text_color(t.fg_primary.to_gpui()).child("Nexo IDE"))
                    .child(
                        div()
                            .id("title-workspace-btn")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(t.bg_subtle.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(11.))
                            .text_color(t.fg_secondary.to_gpui())
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                    this.open_folder_dialog(w, cx);
                                }),
                            )
                            .child(SharedString::from(
                                self.workspace_display_name().to_string(),
                            )),
                    )
                    .child(
                        div()
                            .id("title-quick-open-btn")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(t.bg_canvas.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(11.))
                            .text_color(t.fg_muted.to_gpui())
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                    this.open_palette(PaletteMode::QuickOpen, w, cx);
                                }),
                            )
                            .child("Buscar archivo (Ctrl+P)"),
                    )
                    .child(
                        div()
                            .id("title-cmd-palette-btn")
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(t.bg_subtle.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(11.))
                            .text_color(t.fg_secondary.to_gpui())
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                    this.open_palette(PaletteMode::CommandPalette, w, cx);
                                }),
                            )
                            .child("Comandos (F1)"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(self.icon_toggle_button(
                        "toggle-left",
                        "icons/panel-left.svg",
                        primary_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_primary_sidebar();
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.icon_toggle_button(
                        "toggle-bottom",
                        "icons/panel-bottom.svg",
                        bottom_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_bottom_panel();
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.icon_toggle_button(
                        "toggle-right",
                        "icons/panel-right.svg",
                        secondary_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_secondary_sidebar();
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .id("theme-cycle-btn")
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(t.bg_subtle.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(11.))
                            .text_color(t.fg_secondary.to_gpui())
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    this.cycle_theme(cx);
                                }),
                            )
                            .child(SharedString::from(self.theme.name.clone())),
                    ),
            )
    }

    fn icon_toggle_button(
        &self,
        id: &'static str,
        icon_path: &'static str,
        active: bool,
        on_click: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let t = &self.theme.tokens;
        div()
            .id(id)
            .w(px(26.))
            .h(px(24.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if active {
                t.bg_selection.to_gpui()
            } else {
                t.bg_subtle.to_gpui()
            })
            .hover(|s| s.bg(t.bg_hover.to_gpui()))
            .on_mouse_up(MouseButton::Left, on_click)
            .child(svg().path(icon_path).size(px(15.)).text_color(if active {
                t.accent_primary.to_gpui()
            } else {
                t.fg_secondary.to_gpui()
            }))
    }

    fn render_activity_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let zone_focused = self.state.focus_zone == FocusZone::ActivityRail;
        let primary_open = self.state.effective_primary_open();

        let make_item = |view: SidebarView, idx: usize| {
            let selected = primary_open && self.state.active_sidebar == view;
            div()
                .id(("activity-item", idx))
                .w(px(36.))
                .h(px(36.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if selected {
                    t.bg_selection.to_gpui()
                } else {
                    t.bg_surface.to_gpui()
                })
                .border_l_2()
                .border_color(if selected {
                    t.accent_primary.to_gpui()
                } else {
                    t.bg_surface.to_gpui()
                })
                .hover(|s| s.bg(t.bg_hover.to_gpui()))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                        this.state.select_activity(view);
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                )
                .child(
                    svg()
                        .path(view.icon_path())
                        .size(px(20.))
                        .text_color(if selected {
                            t.fg_primary.to_gpui()
                        } else {
                            t.fg_secondary.to_gpui()
                        }),
                )
        };

        div()
            .id("activity-rail")
            .track_focus(&self.handles.activity)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, w, cx| {
                    this.state.focus_zone = FocusZone::ActivityRail;
                    this.focus_active_zone(w, cx);
                    cx.notify();
                }),
            )
            .w(px(ACTIVITY_RAIL_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .items_center()
            .py(px(6.))
            .bg(t.bg_surface.to_gpui())
            .border_r_1()
            .border_color(if zone_focused {
                t.border_focus.to_gpui()
            } else {
                t.border_subtle.to_gpui()
            })
            .child(
                div().flex().flex_col().items_center().gap(px(4.)).children(
                    SidebarView::PRIMARY
                        .into_iter()
                        .enumerate()
                        .map(|(ix, view)| make_item(view, ix)),
                ),
            )
            .child(make_item(SidebarView::Settings, 99))
    }

    fn render_small_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        primary: bool,
        danger: bool,
        on_click: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let t = &self.theme.tokens;
        let bg = if danger {
            t.status_danger.to_gpui()
        } else if primary {
            t.accent_primary.to_gpui()
        } else {
            t.bg_surface.to_gpui()
        };
        let fg = if danger || primary {
            t.fg_inverse.to_gpui()
        } else {
            t.fg_primary.to_gpui()
        };
        div()
            .id(id)
            .px(px(8.))
            .py(px(3.))
            .rounded(px(4.))
            .bg(bg)
            .border_1()
            .border_color(if primary || danger {
                bg
            } else {
                t.border_strong.to_gpui()
            })
            .text_size(px(11.))
            .text_color(fg)
            .cursor_pointer()
            .hover(|s| {
                if primary {
                    s.bg(t.accent_primary_hover.to_gpui())
                } else {
                    s.bg(t.bg_hover.to_gpui())
                }
            })
            .on_mouse_up(MouseButton::Left, on_click)
            .child(label.into())
    }

    fn render_primary_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let width = self.state.clamped_primary_width();
        let view = self.state.active_sidebar;
        let header_actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .when(view == SidebarView::Explorer, |row| {
                row.child(self.icon_toggle_button(
                    "explorer-new-file",
                    "icons/file.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        let parent = this.explorer.target_parent_for_create();
                        this.open_explorer_create_dialog(parent, false, w, cx);
                    }),
                ))
                .child(self.icon_toggle_button(
                    "explorer-new-folder",
                    "icons/folder.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        let parent = this.explorer.target_parent_for_create();
                        this.open_explorer_create_dialog(parent, true, w, cx);
                    }),
                ))
                .child(self.icon_toggle_button(
                    "explorer-refresh",
                    "icons/refresh.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        let dirs = this.explorer.loaded_dirs();
                        if dirs.is_empty() {
                            this.refresh_explorer_dir(PathBuf::new(), cx);
                        } else {
                            for dir in dirs {
                                this.refresh_explorer_dir(dir, cx);
                            }
                        }
                        this.refresh_quick_open_index(cx);
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                ))
                .child(self.icon_toggle_button(
                    "explorer-collapse-all",
                    "icons/chevron-up.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        this.explorer.collapse_all();
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                ))
            })
            .when(view == SidebarView::Search, |row| {
                row.child(self.icon_toggle_button(
                    "search-refresh",
                    "icons/refresh.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        this.trigger_global_search(cx);
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                ))
                .child(self.icon_toggle_button(
                    "search-clear",
                    "icons/close.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        this.clear_global_search(cx);
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                ))
            });

        let body = if view == SidebarView::Explorer {
            self.render_explorer_body(cx)
        } else if view == SidebarView::Search {
            self.render_search_sidebar(cx)
        } else {
            let hint = match view {
                SidebarView::Explorer => "",
                SidebarView::Search => "Búsqueda global disponible tras C-021 / A-021.",
                SidebarView::Git => "Control de código fuente disponible tras C-031 / A-031.",
                SidebarView::Debug => "Sesiones DAP disponibles tras C-051 / A-051.",
                SidebarView::Extensions => {
                    "Extensiones WASM locales disponibles tras C-052 / A-052."
                }
                SidebarView::Settings => {
                    "Usa Ctrl+Shift+T o la barra superior para cambiar de tema."
                }
            };
            div()
                .id("settings-panel-body")
                .when(view == SidebarView::Settings, |el| {
                    el.track_focus(&self.settings_focus)
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                            match ev.keystroke.key.as_str() {
                                "up" => {
                                    this.settings_selected_idx =
                                        this.settings_selected_idx.saturating_sub(1);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                                "down" => {
                                    this.settings_selected_idx =
                                        (this.settings_selected_idx + 1).min(4);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                                "enter" | "space" => {
                                    match this.settings_selected_idx {
                                        0..=2 => {
                                            let id = ThemeId::ALL[this.settings_selected_idx];
                                            this.apply_theme_id(id, true, cx);
                                        }
                                        3 => {
                                            let next = this.formatter_ui.toggle_provider();
                                            this.status_notice = Some(format!(
                                                "Proveedor de formato activo: {}.",
                                                provider_label(next)
                                            ));
                                            cx.notify();
                                        }
                                        _ => {
                                            this.formatter_ui.format_on_save =
                                                !this.formatter_ui.format_on_save;
                                            cx.notify();
                                        }
                                    }
                                    cx.stop_propagation();
                                }
                                "escape" => {
                                    this.state.focus_zone = FocusZone::EditorArea;
                                    this.focus_active_zone(w, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                                _ => {}
                            }
                        }))
                })
                .flex_1()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(t.fg_secondary.to_gpui())
                .child(hint)
                .when(view == SidebarView::Settings, |col| {
                    let mut theme_box = div().flex().flex_col().gap(px(6.)).child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.fg_muted.to_gpui())
                            .child("Tema activo (↑/↓ y Enter)"),
                    );
                    for (idx, theme_id) in ThemeId::ALL.into_iter().enumerate() {
                        let active = self.state.theme_id == theme_id;
                        let focused = self.settings_selected_idx == idx;
                        theme_box = theme_box.child(self.render_small_button(
                            ("sidebar-theme", idx),
                            theme_id.display_name(),
                            active || focused,
                            false,
                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                this.settings_selected_idx = idx;
                                this.apply_theme_id(theme_id, true, cx);
                            }),
                        ));
                    }
                    col.child(theme_box)
                        .child(self.render_formatter_settings(cx))
                })
                .child(
                    div()
                        .p(px(8.))
                        .rounded(px(4.))
                        .bg(t.bg_canvas.to_gpui())
                        .border_1()
                        .border_color(t.border_subtle.to_gpui())
                        .text_size(px(11.))
                        .text_color(t.fg_muted.to_gpui())
                        .child(format!(
                            "Ancho actual: {:.0} px (doble clic en divisor para 260 px)",
                            width
                        )),
                )
                .into_any_element()
        };

        self.zone_frame(
            FocusZone::PrimarySidebar,
            div()
                .id("primary-sidebar")
                .when(view == SidebarView::Explorer, |el| {
                    el.key_context("NexoExplorer")
                })
                .track_focus(&self.handles.primary)
                .on_action(cx.listener(Self::on_tree_up))
                .on_action(cx.listener(Self::on_tree_down))
                .on_action(cx.listener(Self::on_tree_left))
                .on_action(cx.listener(Self::on_tree_right))
                .on_action(cx.listener(Self::on_tree_home))
                .on_action(cx.listener(Self::on_tree_end))
                .on_action(cx.listener(Self::on_tree_open))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::PrimarySidebar;
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                )
                .w(px(width))
                .h_full()
                .flex()
                .flex_col()
                .bg(t.bg_surface.to_gpui()),
        )
        .child(
            div()
                .h(px(32.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .text_size(px(11.))
                .text_color(t.fg_secondary.to_gpui())
                .child(view.title())
                .child(header_actions),
        )
        .child(body)
        .into_any_element()
    }

    fn open_global_search_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.active_sidebar = SidebarView::Search;
        self.state.user_primary_open = true;
        self.state.focus_zone = FocusZone::PrimarySidebar;
        window.focus(&self.search_query_input.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn clear_global_search(&mut self, cx: &mut Context<Self>) {
        let ws = self
            .backend
            .as_ref()
            .map(|b| (b.workspace_id(), self.workspace_epoch));
        self.search.reset_for_workspace(ws);
        self.search_query_input
            .update(cx, |inp, cx| inp.set_text("", false, cx));
        self.search_replace_input
            .update(cx, |inp, cx| inp.set_text("", false, cx));
        cx.notify();
    }

    fn collect_open_search_snapshots(&self, cx: &App) -> Vec<OpenDocumentSnapshot> {
        let mut out = Vec::new();
        for tab in &self.tabs.tabs {
            let Some(rel) = tab.relative_path.as_ref() else {
                continue;
            };
            let Some(ed) = self.editors.get(&tab.id) else {
                continue;
            };
            let model = &ed.read(cx).model;
            out.push(OpenDocumentSnapshot {
                path: rel.clone(),
                revision: model.revision(),
                read_only: tab.is_read_only_recovery || model.is_read_only(),
                text: model.text().to_string(),
            });
        }
        out
    }

    fn trigger_global_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query_input.read(cx).text().to_string();
        let exclude_raw = self.search_exclude_input.read(cx).text().to_string();
        let case_sensitive = self.search.case_sensitive;
        let regex = self.search.regex;

        let Some(backend) = self.backend.clone() else {
            self.search.cancel_active();
            self.search.error = Some("Abre primero una carpeta de workspace (Ctrl+O).".into());
            cx.notify();
            return;
        };

        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        if query.is_empty() {
            self.search.reset_for_workspace(Some(expected_ws));
            self.search.error =
                Some("Introduce un texto o patrón para buscar en el workspace.".into());
            cx.notify();
            return;
        }

        let excludes = match parse_exclude_globs(&exclude_raw) {
            Ok(list) => list,
            Err(err) => {
                self.search.reset_for_workspace(Some(expected_ws));
                self.search.error = Some(err.describe());
                cx.notify();
                return;
            }
        };

        let open_docs = self.collect_open_search_snapshots(cx);
        let (seq, cancelled) = self.search.begin_search(
            expected_ws,
            query.clone(),
            exclude_raw,
            case_sensitive,
            regex,
        );
        let request = GlobalSearchRequest {
            pattern: query,
            regex,
            case_sensitive,
            excludes,
        };

        let (event_tx, event_rx) = mpsc::sync_channel::<SearchWorkerEvent>(EVENT_CHANNEL_CAP);
        let worker_cancel = Arc::clone(&cancelled);
        if let Err(err) = std::thread::Builder::new()
            .name("nexo-search-worker".into())
            .spawn(move || {
                run_search_worker(backend, request, open_docs, worker_cancel, event_tx);
            })
        {
            self.search.fail_search(
                expected_ws,
                seq,
                crate::search::GlobalSearchError::Workspace(nexo_contracts::ServiceError::Io(
                    err.kind(),
                )),
            );
            cx.notify();
            return;
        }

        let shared_rx = Arc::new(Mutex::new(event_rx));
        let loop_cancel = Arc::clone(&cancelled);
        cx.spawn(async move |this, cx| {
            loop {
                if loop_cancel.load(Ordering::Acquire) {
                    break;
                }
                let rx_step = Arc::clone(&shared_rx);
                let cancel_step = Arc::clone(&loop_cancel);
                let polled = cx
                    .background_spawn(async move {
                        let Ok(guard) = rx_step.lock() else {
                            return None;
                        };
                        loop {
                            if cancel_step.load(Ordering::Acquire) {
                                return None;
                            }
                            match guard.recv_timeout(Duration::from_millis(25)) {
                                Ok(ev) => return Some(ev),
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                            }
                        }
                    })
                    .await;

                let Some(event) = polled else {
                    break;
                };
                let terminal = matches!(
                    event,
                    SearchWorkerEvent::Finished(_) | SearchWorkerEvent::Error(_)
                );
                let mut keep_going = false;
                let _ = this.update(cx, |view, cx| {
                    if !view.is_workspace_current(expected_ws) || view.search.active_seq != seq {
                        return;
                    }
                    keep_going = match event {
                        SearchWorkerEvent::Batch(items) => {
                            view.search.accept_batch(expected_ws, seq, items)
                        }
                        SearchWorkerEvent::Finished(summary) => {
                            view.search.finish_search(expected_ws, seq, summary);
                            false
                        }
                        SearchWorkerEvent::Error(err) => {
                            view.search.fail_search(expected_ws, seq, err);
                            false
                        }
                    };
                    cx.notify();
                });
                if terminal || !keep_going {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn navigate_to_search_hit(
        &mut self,
        hit: SearchMatchEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_path_blocked_by_explorer_mutation(&hit.path) {
            self.status_notice = Some(
                "Operación del explorador en curso sobre esa ruta; espera a que termine.".into(),
            );
            cx.notify();
            return;
        }

        if let Some(tab_id) = self.tabs.find_by_path(&hit.path) {
            self.tabs.activate(tab_id);
            self.sync_active_syntax(cx);
            if let Some(editor) = self.editors.get(&tab_id).cloned() {
                let valid = editor.update(cx, |ed, cx| {
                    let provenance_ok = if hit.from_open_buffer {
                        hit.source_revision == Some(ed.model.revision())
                    } else {
                        !ed.model.is_dirty()
                    };
                    let range_ok = validate_utf8_hit(
                        ed.model.text(),
                        &hit.bytes,
                        Some(hit.match_text.as_str()),
                    );
                    if provenance_ok
                        && range_ok
                        && hit
                            .snapshot
                            .as_deref()
                            .is_none_or(|text| text == ed.model.text())
                    {
                        ed.select_utf8_range(hit.source_revision, hit.bytes.clone(), cx)
                            .is_ok()
                    } else {
                        false
                    }
                });
                if valid {
                    self.state.focus_zone = FocusZone::EditorArea;
                    window.focus(&editor.read(cx).focus_handle);
                    self.schedule_persist_state(cx);
                } else {
                    self.search.mark_hit_stale(hit.id);
                    self.status_notice = Some(
                        "La coincidencia quedó obsoleta tras cambios en el archivo; vuelve a buscar."
                            .into(),
                    );
                }
                cx.notify();
                return;
            }
        }

        let Some(backend) = self.backend.clone() else {
            self.status_notice = Some("Abre primero una carpeta de workspace (Ctrl+O).".into());
            cx.notify();
            return;
        };
        if let Some(msg) = check_ambiguous_explorer_paths(&self.tabs, &hit.path) {
            self.status_notice = Some(msg);
            cx.notify();
            return;
        }
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        let rel = hit.path.clone();
        let Some(open_seq) = self.tabs.begin_open(&rel) else {
            return;
        };
        let req_path = rel.clone();
        let task = cx.background_spawn(async move { backend.read(&req_path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if !view.is_workspace_current(expected_ws) {
                    return;
                }
                match result {
                    Ok(opened) => {
                        if !view.tabs.finish_open(&rel, open_seq) {
                            return;
                        }
                        let valid_slice = !hit.from_open_buffer
                            && hit
                                .snapshot
                                .as_deref()
                                .is_none_or(|text| text == opened.text)
                            && validate_utf8_hit(
                                &opened.text,
                                &hit.bytes,
                                Some(hit.match_text.as_str()),
                            );
                        let title = opened
                            .relative_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| normalize_rel_display(&opened.relative_path));
                        view.explorer.last_error = None;
                        let tab_id = view.mount_editor_tab(
                            title,
                            Some(opened.relative_path),
                            opened.text,
                            false,
                            true,
                            cx,
                        );
                        if let Some(editor) = view.editors.get(&tab_id).cloned() {
                            if valid_slice {
                                let _ = editor.update(cx, |ed, cx| {
                                    ed.select_utf8_range(None, hit.bytes.clone(), cx)
                                });
                            } else {
                                view.search.mark_hit_stale(hit.id);
                                view.status_notice = Some(
                                    "El archivo cambió en disco antes de navegar; vuelve a buscar."
                                        .into(),
                                );
                            }
                            window.focus(&editor.read(cx).focus_handle);
                        }
                    }
                    Err(err) => {
                        view.tabs.cancel_pending_open(&rel);
                        let msg = describe_service_error(&err).to_string();
                        view.explorer.last_error = Some(msg.clone());
                        view.status_notice = Some(msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preview_global_replace(&mut self, cx: &mut Context<Self>) {
        let replacement = self.search_replace_input.read(cx).text().to_string();
        let mut open_infos = HashMap::new();
        for tab in &self.tabs.tabs {
            let Some(path) = tab.relative_path.as_ref() else {
                continue;
            };
            let Some(ed) = self.editors.get(&tab.id) else {
                continue;
            };
            let model = &ed.read(cx).model;
            open_infos.insert(
                crate::search::normalize_rel_key(path),
                OpenTabSearchInfo {
                    path: path.clone(),
                    revision: model.revision(),
                    is_dirty: model.is_dirty(),
                    is_read_only: tab.is_read_only_recovery || model.is_read_only(),
                    is_blocked_by_explorer: self.is_path_blocked_by_explorer_mutation(path),
                },
            );
        }
        let result = self.search.build_preview(replacement, |path| {
            open_infos
                .get(&crate::search::normalize_rel_key(path))
                .cloned()
        });
        match result {
            Ok(_) => self.search.error = None,
            Err(msg) => self.search.error = Some(msg),
        }
        cx.notify();
    }

    fn apply_global_replace_preview(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.search.preview.clone() else {
            return;
        };
        if self.search.is_searching {
            self.status_notice =
                Some("Espera a que finalice la búsqueda antes de reemplazar.".into());
            cx.notify();
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.status_notice = Some("No hay workspace abierto.".into());
            cx.notify();
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);

        let mut open_applied_files = 0usize;
        let mut open_applied_hits = 0usize;
        let mut open_skipped = 0usize;
        let mut open_errors = Vec::new();
        let mut disk_targets = Vec::new();

        for file in preview.files {
            let selected: Vec<_> = file.items.iter().filter(|i| i.selected).cloned().collect();
            if selected.is_empty() {
                continue;
            }
            if self.is_path_blocked_by_explorer_mutation(&file.path) {
                open_skipped += selected.len();
                open_errors.push(format!(
                    "{}: bloqueado por mutación del explorador.",
                    file.display_path
                ));
                continue;
            }
            if let Some(tab_id) = self.tabs.find_by_path(&file.path) {
                let Some(tab) = self.tabs.tab(tab_id) else {
                    continue;
                };
                if tab.is_read_only_recovery {
                    open_skipped += selected.len();
                    continue;
                }
                if let Some(editor) = self.editors.get(&tab_id).cloned() {
                    let applied = editor.update(cx, |ed, cx| {
                        let current_rev = ed.model.revision();
                        let text = ed.model.text();
                        if file
                            .snapshot
                            .as_deref()
                            .is_some_and(|snapshot| snapshot != text)
                        {
                            return Err(selected.len());
                        }
                        let mut verified = Vec::new();
                        let mut expected_rev = None;
                        let mut skipped_here = 0usize;
                        for item in &selected {
                            let provenance_ok = if file.from_open_buffer {
                                match item.source_revision {
                                    Some(rev) => {
                                        expected_rev = Some(rev);
                                        rev == current_rev
                                    }
                                    None => !ed.model.is_dirty(),
                                }
                            } else {
                                item.source_revision.is_none() && !ed.model.is_dirty()
                            };
                            if provenance_ok
                                && validate_utf8_hit(text, &item.bytes, Some(&item.match_text))
                            {
                                verified.push((item.bytes.clone(), item.replacement_text.clone()));
                            } else {
                                skipped_here += 1;
                            }
                        }
                        if verified.is_empty() {
                            return Err(skipped_here);
                        }
                        match ed.replace_ranges_bytes(expected_rev, verified, cx) {
                            Ok(n) => Ok((n, skipped_here)),
                            Err(_) => Err(selected.len()),
                        }
                    });
                    match applied {
                        Ok((n, sk)) => {
                            if n > 0 {
                                open_applied_files += 1;
                            }
                            open_applied_hits += n;
                            open_skipped += sk;
                        }
                        Err(sk) => {
                            open_skipped += sk;
                            open_errors.push(format!(
                                "{}: la revisión cambió o el rango UTF-8 quedó obsoleto.",
                                file.display_path
                            ));
                        }
                    }
                    continue;
                }
            }
            if file.from_open_buffer || selected.iter().any(|i| i.source_revision.is_some()) {
                open_skipped += selected.len();
                open_errors.push(format!(
                    "{}: la pestaña abierta se cerró antes de aplicar el reemplazo.",
                    file.display_path
                ));
                continue;
            }
            disk_targets.push(file);
        }

        self.search.preview = None;
        if disk_targets.is_empty() {
            let mut summary = format!(
                "Reemplazadas {open_applied_hits} coincidencias en {open_applied_files} pestaña(s) abierta(s)"
            );
            if open_skipped > 0 {
                summary.push_str(&format!(" ({open_skipped} omitida(s)/obsoleta(s))"));
            }
            summary.push('.');
            if let Some(first_err) = open_errors.first() {
                self.search.error = Some(first_err.clone());
            }
            self.search.last_report = Some(summary.clone());
            self.status_notice = Some(summary);
            if open_applied_hits > 0 {
                self.trigger_global_search(cx);
            }
            cx.notify();
            return;
        }

        let task =
            cx.background_spawn(
                async move { apply_disk_replacements(backend.as_ref(), &disk_targets) },
            );
        cx.spawn(async move |this, cx| {
            let disk = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.is_workspace_current(expected_ws) {
                    return;
                }
                let total_files = open_applied_files + disk.applied_files;
                let total_hits = open_applied_hits + disk.applied_hits;
                let total_skipped = open_skipped + disk.skipped_stale;
                let mut report = format!(
                    "Reemplazo completado: {total_hits} coincidencia(s) en {total_files} archivo(s)"
                );
                if total_skipped > 0 {
                    report.push_str(&format!(" · {total_skipped} omitida(s)/obsoleta(s)"));
                }
                report.push('.');
                if let Some(err) = disk.errors.first().or(open_errors.first()) {
                    view.search.error = Some(err.clone());
                } else {
                    view.search.error = None;
                }
                view.search.last_report = Some(report.clone());
                view.status_notice = Some(report);
                view.refresh_explorer_dir(PathBuf::new(), cx);
                view.refresh_quick_open_index(cx);
                view.trigger_global_search(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_local_find_bar(
        &mut self,
        show_replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_editor().is_none() {
            self.open_global_search_panel(window, cx);
            return;
        }
        self.local_search.open = true;
        if show_replace {
            self.local_search.show_replace = true;
        }
        self.recompute_local_search(false, cx);
        window.focus(&self.local_find_input.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn recompute_local_search(&mut self, jump_to_match: bool, cx: &mut Context<Self>) {
        self.local_search.query = self.local_find_input.read(cx).text().to_string();
        let Some(editor) = self.active_editor().cloned() else {
            self.local_search.matches.clear();
            self.local_search.active_idx = None;
            return;
        };
        let (text, rev, cursor) = {
            let ed = editor.read(cx);
            (
                ed.model.text().to_string(),
                ed.model.revision(),
                ed.model.selection_range().start,
            )
        };
        self.local_search.recompute(&text, rev, cursor);
        if jump_to_match
            && let Some(idx) = self.local_search.active_idx
            && let Some(range) = self.local_search.matches.get(idx).cloned()
        {
            let _ = editor.update(cx, |ed, cx| ed.select_utf8_range(Some(rev), range, cx));
        }
    }

    fn step_local_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        let current_rev = editor.read(cx).model.revision();
        if self.local_search.revision != Some(current_rev) {
            self.recompute_local_search(false, cx);
        }
        if let Some(range) = self.local_search.step(forward) {
            let rev = editor.read(cx).model.revision();
            if editor
                .update(cx, |ed, cx| ed.select_utf8_range(Some(rev), range, cx))
                .is_err()
            {
                self.recompute_local_search(true, cx);
            }
        }
        cx.notify();
    }

    fn replace_current_local_match(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        if editor.read(cx).model.is_read_only() {
            self.status_notice = Some("Documento de solo lectura.".into());
            cx.notify();
            return;
        }
        let replacement = self.local_replace_input.read(cx).text().to_string();
        let current_rev = editor.read(cx).model.revision();
        if self.local_search.revision != Some(current_rev) {
            self.recompute_local_search(true, cx);
            cx.notify();
            return;
        }
        let Some(idx) = self.local_search.active_idx else {
            return;
        };
        let Some(range) = self.local_search.matches.get(idx).cloned() else {
            return;
        };
        let _ = editor.update(cx, |ed, cx| {
            ed.replace_ranges_bytes(Some(current_rev), vec![(range, replacement)], cx)
        });
        self.recompute_local_search(true, cx);
        cx.notify();
    }

    fn replace_all_local_matches(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        if editor.read(cx).model.is_read_only() {
            self.status_notice = Some("Documento de solo lectura.".into());
            cx.notify();
            return;
        }
        self.recompute_local_search(false, cx);
        if self.local_search.matches.is_empty() {
            return;
        }
        let replacement = self.local_replace_input.read(cx).text().to_string();
        let rev = editor.read(cx).model.revision();
        let edits: Vec<(std::ops::Range<usize>, String)> = self
            .local_search
            .matches
            .iter()
            .cloned()
            .map(|r| (r, replacement.clone()))
            .collect();
        let count = editor
            .update(cx, |ed, cx| ed.replace_ranges_bytes(Some(rev), edits, cx))
            .unwrap_or(0);
        self.status_notice = Some(format!(
            "Reemplazadas {count} coincidencia(s) en el archivo actual."
        ));
        self.recompute_local_search(false, cx);
        cx.notify();
    }

    fn render_search_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let file_count = self.search.groups.len();
        let total_hits = self.search.total_hits;
        let query_empty = self.search.query.trim().is_empty();

        let controls = div()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .border_b_1()
            .border_color(t.border_subtle.to_gpui())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "enter" {
                    this.trigger_global_search(cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(self.search_query_input.clone()),
                    )
                    .child(self.render_small_button(
                        "search-case-toggle",
                        "Aa",
                        self.search.case_sensitive,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.search.case_sensitive = !this.search.case_sensitive;
                            this.search.preview = None;
                            if !this.search_query_input.read(cx).text().is_empty() {
                                this.trigger_global_search(cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    ))
                    .child(self.render_small_button(
                        "search-regex-toggle",
                        ".*",
                        self.search.regex,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.search.regex = !this.search.regex;
                            this.search.preview = None;
                            if !this.search_query_input.read(cx).text().is_empty() {
                                this.trigger_global_search(cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(self.search_replace_input.clone()),
                    )
                    .child(self.render_small_button(
                        "search-preview-btn",
                        "Vista previa",
                        self.search.preview.is_some(),
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.preview_global_replace(cx);
                        }),
                    )),
            )
            .child(self.search_exclude_input.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.fg_muted.to_gpui())
                            .child(if self.search.is_searching {
                                format!("Buscando… ({total_hits})")
                            } else if total_hits == 0 && query_empty {
                                "Listo para buscar".into()
                            } else {
                                format!("{total_hits} en {file_count} archivo(s)")
                            }),
                    )
                    .child(if self.search.is_searching {
                        self.render_small_button(
                            "search-stop-btn",
                            "Detener",
                            false,
                            true,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.search.cancel_active();
                                cx.notify();
                            }),
                        )
                    } else {
                        self.render_small_button(
                            "search-run-btn",
                            "Buscar",
                            true,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.trigger_global_search(cx);
                            }),
                        )
                    }),
            )
            .when(self.search.truncated || self.search.skipped > 0, |col| {
                col.child(
                    div()
                        .text_size(px(10.))
                        .text_color(t.status_warning.to_gpui())
                        .child(format!(
                            "{}{}",
                            if self.search.truncated {
                                "Resultados truncados por límite · "
                            } else {
                                ""
                            },
                            if self.search.skipped > 0 {
                                format!("{} archivo(s) omitido(s)", self.search.skipped)
                            } else {
                                "alcance parcial".into()
                            }
                        )),
                )
            })
            .when_some(self.search.error.clone(), |col, err| {
                col.child(
                    div()
                        .p(px(6.))
                        .rounded(px(4.))
                        .bg(t.bg_subtle.to_gpui())
                        .border_1()
                        .border_color(t.status_danger.to_gpui())
                        .text_size(px(11.))
                        .text_color(t.status_danger.to_gpui())
                        .child(err),
                )
            })
            .when_some(self.search.last_report.clone(), |col, rep| {
                col.child(
                    div()
                        .p(px(6.))
                        .rounded(px(4.))
                        .bg(t.bg_subtle.to_gpui())
                        .border_1()
                        .border_color(t.accent_primary.to_gpui())
                        .text_size(px(11.))
                        .text_color(t.fg_primary.to_gpui())
                        .child(rep),
                )
            });

        let content = if let Some(preview) = &self.search.preview {
            self.render_search_preview(preview, cx)
        } else {
            let mut results = div()
                .id("search-results-scroll")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .py(px(4.));

            if self.search.groups.is_empty() {
                results = results.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .text_size(px(11.))
                        .text_color(t.fg_muted.to_gpui())
                        .child(if self.backend.is_none() {
                            "Abre un workspace para buscar en sus archivos."
                        } else if self.search.is_searching {
                            "Recorriendo archivos del workspace…"
                        } else {
                            "Sin resultados activos. Pulsa Buscar o Enter."
                        }),
                );
            } else {
                for (g_idx, group) in self.search.groups.iter().enumerate() {
                    let count = group.hits.len();
                    let from_open = group.hits.first().is_some_and(|h| h.from_open_buffer);
                    let chevron = if group.collapsed {
                        "icons/chevron-right.svg"
                    } else {
                        "icons/chevron-down.svg"
                    };
                    results = results.child(
                        div()
                            .id(("search-file-group", g_idx))
                            .px(px(8.))
                            .py(px(4.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    this.search.toggle_group_collapsed(g_idx);
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        svg()
                                            .path(chevron)
                                            .size(px(12.))
                                            .text_color(t.fg_muted.to_gpui()),
                                    )
                                    .child(
                                        svg()
                                            .path(icon_for_filename(&group.display_path))
                                            .size(px(13.))
                                            .text_color(t.fg_secondary.to_gpui()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(t.fg_primary.to_gpui())
                                            .child(SharedString::from(group.display_path.clone())),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(5.))
                                    .rounded(px(8.))
                                    .bg(t.bg_subtle.to_gpui())
                                    .text_size(px(10.))
                                    .text_color(if from_open {
                                        t.accent_primary.to_gpui()
                                    } else {
                                        t.fg_secondary.to_gpui()
                                    })
                                    .child(if from_open {
                                        format!("{count} · abierto")
                                    } else {
                                        count.to_string()
                                    }),
                            ),
                    );

                    if !group.collapsed {
                        for (h_idx, hit) in group.hits.iter().enumerate() {
                            let hit_clone = hit.clone();
                            let snippet = if validate_utf8_hit(
                                &hit.line_preview,
                                &hit.line_match_range,
                                None,
                            ) {
                                let pre = &hit.line_preview[..hit.line_match_range.start];
                                let mid = &hit.line_preview[hit.line_match_range.clone()];
                                let post = &hit.line_preview[hit.line_match_range.end..];
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_row()
                                    .overflow_hidden()
                                    .text_size(px(11.))
                                    .child(
                                        div()
                                            .text_color(t.fg_secondary.to_gpui())
                                            .child(SharedString::from(pre.to_string())),
                                    )
                                    .child(
                                        div()
                                            .px(px(2.))
                                            .rounded(px(2.))
                                            .bg(t.bg_selection.to_gpui())
                                            .text_color(t.accent_primary.to_gpui())
                                            .child(SharedString::from(mid.to_string())),
                                    )
                                    .child(
                                        div()
                                            .text_color(t.fg_secondary.to_gpui())
                                            .child(SharedString::from(post.to_string())),
                                    )
                            } else {
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(11.))
                                    .text_color(t.fg_secondary.to_gpui())
                                    .child(SharedString::from(hit.line_preview.clone()))
                            };

                            results = results.child(
                                div()
                                    .id(("search-hit", (g_idx << 16) + h_idx))
                                    .pl(px(24.))
                                    .pr(px(8.))
                                    .py(px(3.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                            this.navigate_to_search_hit(hit_clone.clone(), w, cx);
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(if hit.stale {
                                                t.status_warning.to_gpui()
                                            } else {
                                                t.fg_muted.to_gpui()
                                            })
                                            .child(if hit.stale {
                                                format!("L{} [obsoleto]", hit.line)
                                            } else {
                                                format!("L{}:{}", hit.line, hit.col)
                                            }),
                                    )
                                    .child(snippet),
                            );
                        }
                    }
                }
            }
            results.into_any_element()
        };

        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(controls)
            .child(content)
            .into_any_element()
    }

    fn render_search_preview(
        &self,
        preview: &ReplacePreview,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme.tokens;
        let selected = preview.selected_count();
        let total = preview.total_items();

        let mut list = div()
            .id("search-preview-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .py(px(4.));

        for (f_idx, file) in preview.files.iter().enumerate() {
            let file_tag = if file.read_only {
                " [Solo lectura]"
            } else if file.blocked_by_explorer {
                " [Bloqueado]"
            } else if file.from_open_buffer {
                " [Abierto]"
            } else {
                ""
            };
            list = list.child(
                div()
                    .id(("preview-file", f_idx))
                    .px(px(8.))
                    .py(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .bg(t.bg_subtle.to_gpui())
                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.search.toggle_preview_file(f_idx);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(if file.is_editable() {
                                t.fg_primary.to_gpui()
                            } else {
                                t.status_warning.to_gpui()
                            })
                            .child(format!("{}{}", file.display_path, file_tag)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(t.fg_muted.to_gpui())
                            .child(format!(
                                "{}/{}",
                                file.items.iter().filter(|i| i.selected).count(),
                                file.items.len()
                            )),
                    ),
            );

            for (i_idx, item) in file.items.iter().enumerate() {
                let mark = if !file.is_editable() {
                    "[—]"
                } else if item.selected {
                    "[x]"
                } else {
                    "[ ]"
                };
                list = list.child(
                    div()
                        .id(("preview-item", (f_idx << 16) + i_idx))
                        .pl(px(16.))
                        .pr(px(8.))
                        .py(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .border_b_1()
                        .border_color(t.border_subtle.to_gpui())
                        .cursor_pointer()
                        .hover(|s| s.bg(t.bg_hover.to_gpui()))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                this.search.toggle_preview_item(f_idx, i_idx);
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(10.))
                                .text_color(t.fg_muted.to_gpui())
                                .child(mark)
                                .child(format!("L{}:{}", item.line, item.col)),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.status_danger.to_gpui())
                                .truncate()
                                .child(format!("- {}", item.before_line)),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.accent_primary.to_gpui())
                                .truncate()
                                .child(format!("+ {}", item.after_line)),
                        ),
                );
            }
        }

        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .bg(t.bg_subtle.to_gpui())
                    .border_b_1()
                    .border_color(t.border_subtle.to_gpui())
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.fg_primary.to_gpui())
                            .child(format!("Vista previa: {selected}/{total}")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.))
                            .child(self.render_small_button(
                                "preview-cancel",
                                "Cancelar",
                                false,
                                false,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    this.search.preview = None;
                                    cx.notify();
                                }),
                            ))
                            .child(self.render_small_button(
                                "preview-apply",
                                format!("Aplicar ({selected})"),
                                selected > 0,
                                false,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    this.apply_global_replace_preview(cx);
                                }),
                            )),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_local_find_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let total = self.local_search.matches.len();
        let counter = match self.local_search.active_idx {
            Some(idx) if total > 0 => format!("{}/{}", idx + 1, total),
            _ => "0/0".to_string(),
        };

        div()
            .id("local-find-bar")
            .px(px(10.))
            .py(px(6.))
            .bg(t.bg_surface.to_gpui())
            .border_b_1()
            .border_color(t.border_subtle.to_gpui())
            .flex()
            .flex_col()
            .gap(px(4.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "enter" {
                    this.step_local_search(!ev.keystroke.modifiers.shift, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(self.render_small_button(
                        "local-replace-toggle",
                        if self.local_search.show_replace {
                            "v"
                        } else {
                            ">"
                        },
                        self.local_search.show_replace,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.local_search.show_replace = !this.local_search.show_replace;
                            cx.notify();
                        }),
                    ))
                    .child(div().w(px(220.)).child(self.local_find_input.clone()))
                    .child(self.render_small_button(
                        "local-case-toggle",
                        "Aa",
                        self.local_search.case_sensitive,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.local_search.case_sensitive = !this.local_search.case_sensitive;
                            this.recompute_local_search(true, cx);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .min_w(px(44.))
                            .text_size(px(11.))
                            .text_color(t.fg_muted.to_gpui())
                            .child(counter),
                    )
                    .child(self.render_small_button(
                        "local-prev-btn",
                        "Anterior",
                        false,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.step_local_search(false, cx);
                        }),
                    ))
                    .child(self.render_small_button(
                        "local-next-btn",
                        "Siguiente",
                        false,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.step_local_search(true, cx);
                        }),
                    ))
                    .child(self.render_small_button(
                        "local-close-btn",
                        "Cerrar",
                        false,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.local_search.open = false;
                            this.state.focus_zone = FocusZone::EditorArea;
                            if let Some(ed) = this.active_editor() {
                                w.focus(&ed.read(cx).focus_handle);
                            }
                            cx.notify();
                        }),
                    )),
            )
            .when(self.local_search.show_replace, |col| {
                col.child(
                    div()
                        .pl(px(26.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(div().w(px(220.)).child(self.local_replace_input.clone()))
                        .child(self.render_small_button(
                            "local-replace-one",
                            "Reemplazar",
                            false,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.replace_current_local_match(cx);
                            }),
                        ))
                        .child(self.render_small_button(
                            "local-replace-all",
                            "Reemplazar todo",
                            true,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.replace_all_local_matches(cx);
                            }),
                        )),
                )
            })
            .into_any_element()
    }

    fn render_explorer_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        if self.backend.is_none() {
            return div()
                .flex_1()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.fg_secondary.to_gpui())
                        .child("No hay ninguna carpeta abierta todavía."),
                )
                .child(self.render_small_button(
                    "explorer-open-folder",
                    "Abrir carpeta… (Ctrl+O)",
                    true,
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        this.open_folder_dialog(w, cx);
                    }),
                ))
                .into_any_element();
        }
        let rows = self.explorer.visible_rows.clone();
        let selected = self.explorer.selected_path.clone();
        let recoveries = self.explorer.recovery_items.clone();
        let show_rec = self.explorer.show_recovery;

        let mut tree = div()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .py(px(4.));

        tree = tree.child(
            div()
                .px(px(10.))
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_size(px(11.))
                .text_color(t.fg_secondary.to_gpui())
                .child(
                    svg()
                        .path("icons/folder-open.svg")
                        .size(px(14.))
                        .text_color(t.accent_primary.to_gpui()),
                )
                .child(SharedString::from(
                    self.explorer.workspace_name.to_uppercase(),
                )),
        );

        if let Some(err) = &self.explorer.last_error {
            tree = tree.child(
                div()
                    .mx(px(8.))
                    .my(px(4.))
                    .p(px(6.))
                    .rounded(px(4.))
                    .bg(t.bg_canvas.to_gpui())
                    .border_1()
                    .border_color(t.status_danger.to_gpui())
                    .text_size(px(11.))
                    .text_color(t.fg_primary.to_gpui())
                    .child(SharedString::from(err.clone())),
            );
        }

        for (idx, row) in rows.into_iter().enumerate() {
            let is_selected = selected.as_ref() == Some(&row.relative_path);
            let is_dir = row.kind == WorkspaceEntryKind::Directory;
            let is_symlink = row.kind == WorkspaceEntryKind::Symlink;
            let row_icon = match row.kind {
                WorkspaceEntryKind::Directory => {
                    if row.expanded {
                        "icons/folder-open.svg"
                    } else {
                        "icons/folder.svg"
                    }
                }
                WorkspaceEntryKind::Symlink => "icons/git-branch.svg",
                _ => icon_for_filename(&row.name),
            };
            let icon_color = if is_dir {
                t.accent_primary.to_gpui()
            } else if is_symlink {
                t.status_warning.to_gpui()
            } else {
                t.fg_secondary.to_gpui()
            };
            let row_path = row.relative_path.clone();
            let row_kind = row.kind;
            let ctx_path = row.relative_path.clone();
            let ctx_kind = row.kind;

            tree = tree.child(
                div()
                    .id(("explorer-row", idx))
                    .h(px(24.))
                    .pl(px(10.0 + row.depth as f32 * 14.0))
                    .pr(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .bg(if is_selected {
                        t.bg_selection.to_gpui()
                    } else {
                        t.bg_surface.to_gpui()
                    })
                    .border_l_2()
                    .border_color(if is_selected {
                        t.accent_primary.to_gpui()
                    } else {
                        t.bg_surface.to_gpui()
                    })
                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.state.focus_zone = FocusZone::PrimarySidebar;
                            this.activate_explorer_row(row_path.clone(), row_kind, cx);
                            this.focus_active_zone(w, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.explorer.selected_path = Some(ctx_path.clone());
                            this.context_menu = Some(ContextMenuState {
                                position: ev.position,
                                target: ContextMenuTarget::ExplorerRow {
                                    path: ctx_path.clone(),
                                    kind: ctx_kind,
                                },
                            });
                            cx.notify();
                        }),
                    )
                    .when(is_dir, |r| {
                        r.child(
                            svg()
                                .path(if row.expanded {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/chevron-right.svg"
                                })
                                .size(px(12.))
                                .text_color(t.fg_muted.to_gpui()),
                        )
                    })
                    .child(svg().path(row_icon).size(px(14.)).text_color(icon_color))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_size(px(12.))
                            .text_color(if is_symlink {
                                t.fg_muted.to_gpui()
                            } else {
                                t.fg_primary.to_gpui()
                            })
                            .child(SharedString::from(row.name)),
                    ),
            );
        }

        let mut container = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .justify_between()
            .child(tree);

        if !recoveries.is_empty() {
            let rec_count = recoveries.len();
            let mut rec_panel = div()
                .w_full()
                .border_t_1()
                .border_color(t.border_subtle.to_gpui())
                .bg(t.bg_subtle.to_gpui())
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("recovery-toggle")
                        .px(px(10.))
                        .py(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.bg_hover.to_gpui()))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.explorer.show_recovery = !this.explorer.show_recovery;
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(13.))
                                        .text_color(t.status_warning.to_gpui()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.fg_secondary.to_gpui())
                                        .child(format!("Recuperación ({rec_count})")),
                                ),
                        )
                        .child(
                            svg()
                                .path(if show_rec {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/chevron-right.svg"
                                })
                                .size(px(12.))
                                .text_color(t.fg_muted.to_gpui()),
                        ),
                );

            if show_rec {
                for (ix, item) in recoveries.into_iter().enumerate() {
                    let prev_open = item.previous_path.clone();
                    let prev_ctx = item.previous_path.clone();
                    let label = normalize_rel_display(&item.dir_path);
                    rec_panel = rec_panel.child(
                        div()
                            .id(("recovery-item", ix))
                            .px(px(12.))
                            .py(px(4.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    this.context_menu = None;
                                    if item.has_previous {
                                        this.open_workspace_file(prev_open.clone(), true, true, cx);
                                    }
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    this.context_menu = Some(ContextMenuState {
                                        position: ev.position,
                                        target: ContextMenuTarget::RecoverySnapshot {
                                            previous_path: prev_ctx.clone(),
                                        },
                                    });
                                    cx.notify();
                                }),
                            )
                            .child(
                                svg()
                                    .path("icons/file.svg")
                                    .size(px(13.))
                                    .text_color(t.status_warning.to_gpui()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_size(px(11.))
                                    .text_color(t.fg_primary.to_gpui())
                                    .child(SharedString::from(label)),
                            ),
                    );
                }
            }

            container = container.child(rec_panel);
        }

        container.into_any_element()
    }

    fn render_editor_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let active_tab = self.tabs.active_tab().cloned();
        let active_editor = self.active_editor().cloned();

        let mut tab_strip = div()
            .h(px(34.))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .overflow_hidden()
            .bg(t.bg_subtle.to_gpui())
            .border_b_1()
            .border_color(t.border_subtle.to_gpui());

        for (ix, tab) in self.tabs.tabs.iter().enumerate() {
            let is_active = self.tabs.active == Some(tab.id);
            let is_dirty = self
                .editors
                .get(&tab.id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty());
            let has_alert = matches!(
                tab.sync_state,
                DocumentSyncState::ExternalConflict { .. } | DocumentSyncState::SaveFailed { .. }
            );
            let tab_id_click = tab.id;
            let tab_id_close = tab.id;
            let tab_id_ctx = tab.id;
            let title_text = if tab.is_read_only_recovery {
                format!("{} [Solo lectura · Recup.]", tab.title)
            } else {
                tab.title.clone()
            };

            tab_strip = tab_strip.child(
                div()
                    .id(("doc-tab", ix))
                    .h_full()
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .bg(if is_active {
                        t.bg_surface.to_gpui()
                    } else {
                        t.bg_subtle.to_gpui()
                    })
                    .border_t_2()
                    .border_r_1()
                    .border_color(if is_active {
                        if has_alert {
                            t.status_danger.to_gpui()
                        } else {
                            t.accent_primary.to_gpui()
                        }
                    } else {
                        t.border_subtle.to_gpui()
                    })
                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.tabs.activate(tab_id_click);
                            this.sync_active_syntax(cx);
                            this.state.focus_zone = FocusZone::EditorArea;
                            this.schedule_persist_state(cx);
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.tabs.activate(tab_id_ctx);
                            this.sync_active_syntax(cx);
                            this.context_menu = Some(ContextMenuState {
                                position: ev.position,
                                target: ContextMenuTarget::DocumentTab { tab_id: tab_id_ctx },
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        svg()
                            .path(icon_for_filename(&tab.title))
                            .size(px(14.))
                            .text_color(if tab.is_read_only_recovery {
                                t.status_warning.to_gpui()
                            } else if is_active {
                                t.accent_primary.to_gpui()
                            } else {
                                t.fg_muted.to_gpui()
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if is_active {
                                t.fg_primary.to_gpui()
                            } else {
                                t.fg_secondary.to_gpui()
                            })
                            .child(SharedString::from(title_text)),
                    )
                    .when(is_dirty, |row| {
                        row.child(
                            div()
                                .text_size(px(10.))
                                .text_color(t.status_warning.to_gpui())
                                .child("●"),
                        )
                    })
                    .when(has_alert, |row| {
                        row.child(
                            svg()
                                .path("icons/warning.svg")
                                .size(px(12.))
                                .text_color(t.status_danger.to_gpui()),
                        )
                    })
                    .child(
                        div()
                            .id(("tab-close", ix))
                            .w(px(16.))
                            .h(px(16.))
                            .rounded(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(t.bg_selection.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.request_close_tab(tab_id_close, cx);
                                }),
                            )
                            .child(
                                svg()
                                    .path("icons/close.svg")
                                    .size(px(11.))
                                    .text_color(t.fg_muted.to_gpui()),
                            ),
                    ),
            );
        }

        let breadcrumb = match (&active_tab, &active_editor) {
            (Some(tab), Some(ed_entity)) => {
                let ed = ed_entity.read(cx);
                let rev = ed.model.revision().0;
                let lines = ed.model.line_count();
                let path_label = tab.display_subtitle();
                let mut text = if tab.is_read_only_recovery {
                    format!(
                        "{} › {} [SOLO LECTURA · Copia de recuperación .nexo-save-*] · {lines} líneas",
                        self.explorer.workspace_name, path_label
                    )
                } else {
                    format!(
                        "{} › {} · Ropey rev {rev} · {lines} líneas",
                        self.explorer.workspace_name, path_label
                    )
                };
                if let Some(rec) = &tab.latest_recovery_path {
                    text.push_str(&format!(" · respaldo: {}", normalize_rel_display(rec)));
                }
                text
            }
            _ => format!("{} › Sin pestañas activas", self.explorer.workspace_name),
        };

        let mut frame = self
            .zone_frame(
                FocusZone::EditorArea,
                div()
                    .id("editor-area")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, w, cx| {
                            this.state.focus_zone = FocusZone::EditorArea;
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    )
                    .flex_1()
                    .min_w(px(MIN_EDITOR_WIDTH))
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(t.bg_canvas.to_gpui()),
            )
            .child(tab_strip)
            .child(
                div()
                    .h(px(24.))
                    .px(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(t.border_subtle.to_gpui())
                    .text_size(px(11.))
                    .text_color(t.fg_muted.to_gpui())
                    .child(SharedString::from(breadcrumb)),
            );

        if let Some(banner) = active_tab
            .as_ref()
            .and_then(|tab| self.render_document_banner(tab, cx))
        {
            frame = frame.child(banner);
        }

        if self.local_search.open && active_editor.is_some() {
            frame = frame.child(self.render_local_find_bar(cx));
        }

        let viewport = match active_editor {
            Some(editor) => div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .child(editor)
                .into_any_element(),
            None => self.render_welcome_screen(cx),
        };

        frame.child(viewport).into_any_element()
    }

    fn render_welcome_screen(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let has_workspace = self.backend.is_some();
        let shortcuts = [
            ("Abrir carpeta", "Ctrl+O"),
            ("Quick Open (ir a archivo)", "Ctrl+P"),
            ("Paleta de comandos", "Ctrl+Shift+P / F1"),
            ("Guardar / cerrar pestaña", "Ctrl+S / Ctrl+W"),
            ("Cambiar tema visual", "Ctrl+Shift+T"),
            ("Alternar explorador / inferior", "Ctrl+B / Ctrl+J"),
            ("Siguiente / anterior zona", "F6 / Shift+F6"),
        ];

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(42.))
                            .h(px(42.))
                            .rounded(px(8.))
                            .bg(t.bg_surface.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("icons/nexo-mark.svg")
                                    .size(px(24.))
                                    .text_color(t.accent_primary.to_gpui()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(18.))
                                            .text_color(t.fg_primary.to_gpui())
                                            .child("Nexo IDE"),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(t.bg_subtle.to_gpui())
                                            .border_1()
                                            .border_color(t.border_subtle.to_gpui())
                                            .text_size(px(10.))
                                            .text_color(t.fg_muted.to_gpui())
                                            .child(concat!(
                                                "v",
                                                env!("CARGO_PKG_VERSION"),
                                                " · Developer Preview"
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.fg_secondary.to_gpui())
                                    .child(if has_workspace {
                                        "Workspace activo sin pestañas abiertas. Elige un archivo o crea uno nuevo."
                                    } else {
                                        "Editor nativo en Rust. Abre una carpeta o archivo para comenzar."
                                    }),
                            ),
                    ),
            );

        let actions_card = div()
            .flex_1()
            .min_w(px(0.))
            .p(px(14.))
            .rounded(px(8.))
            .bg(t.bg_surface.to_gpui())
            .border_1()
            .border_color(t.border_subtle.to_gpui())
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.fg_primary.to_gpui())
                    .child("Inicio rápido"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .when(!has_workspace, |col| {
                        col.child(self.render_small_button(
                            "welcome-open-folder",
                            "Abrir carpeta… (Ctrl+O)",
                            true,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.open_folder_dialog(w, cx);
                            }),
                        ))
                        .child(self.render_small_button(
                            "welcome-open-file",
                            "Abrir archivo…",
                            false,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.open_welcome_file_dialog(w, cx);
                            }),
                        ))
                        .child(self.render_small_button(
                            "welcome-create-file",
                            "Crear archivo",
                            false,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.create_file_from_welcome(w, cx);
                            }),
                        ))
                    })
                    .when(has_workspace, |col| {
                        col.child(self.render_small_button(
                            "empty-quick-open",
                            "Quick Open (Ctrl+P)",
                            true,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.open_palette(PaletteMode::QuickOpen, w, cx);
                            }),
                        ))
                        .child(self.render_small_button(
                            "empty-create-file",
                            "Crear archivo en el workspace",
                            false,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.create_file_from_welcome(w, cx);
                            }),
                        ))
                        .child(self.render_small_button(
                            "empty-open-folder",
                            "Cambiar carpeta… (Ctrl+O)",
                            false,
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.open_folder_dialog(w, cx);
                            }),
                        ))
                    })
                    .child(self.render_small_button(
                        "welcome-cmd-palette",
                        "Paleta de comandos (F1)",
                        false,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.open_palette(PaletteMode::CommandPalette, w, cx);
                        }),
                    ))
                    .child(self.render_small_button(
                        "welcome-open-settings",
                        "Configuración y temas",
                        false,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.open_settings_from_welcome(w, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .id("welcome-recent-box")
                    .track_focus(&self.recent_list_focus)
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(t.border_subtle.to_gpui())
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        match ev.keystroke.key.as_str() {
                            "up" => {
                                this.recent_state.move_selection(-1);
                                cx.notify();
                            }
                            "down" => {
                                this.recent_state.move_selection(1);
                                cx.notify();
                            }
                            "enter" => {
                                if let Some(item) = this.recent_state.selected_item().cloned() {
                                    this.open_recent_workspace(&item, cx);
                                }
                            }
                            "delete" | "backspace" => {
                                if let Some(item) = this.recent_state.selected_item().cloned() {
                                    this.forget_recent_entry(item.path, cx);
                                }
                            }
                            _ => {}
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.fg_primary.to_gpui())
                                    .child("Proyectos recientes"),
                            )
                            .when(self.recent_workspaces.is_some(), |row| {
                                row.child(self.render_small_button(
                                    "welcome-recent-refresh",
                                    "Actualizar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                        this.refresh_recent_workspaces(cx);
                                    }),
                                ))
                            }),
                    )
                    .child(self.render_recent_workspaces_body(cx)),
            );

        let mut theme_row = div().flex().flex_row().flex_wrap().gap(px(6.));
        for (idx, theme_id) in ThemeId::ALL.into_iter().enumerate() {
            let active = self.state.theme_id == theme_id;
            theme_row = theme_row.child(self.render_small_button(
                ("welcome-theme", idx),
                theme_id.display_name(),
                active,
                false,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    this.apply_theme_id(theme_id, true, cx);
                }),
            ));
        }

        let mut shortcut_list = div().flex().flex_col().gap(px(5.));
        for (label, keys) in shortcuts {
            shortcut_list = shortcut_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.fg_secondary.to_gpui())
                            .child(label),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(t.bg_subtle.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(10.))
                            .text_color(t.fg_primary.to_gpui())
                            .child(keys),
                    ),
            );
        }

        let info_card = div()
            .flex_1()
            .min_w(px(0.))
            .p(px(14.))
            .rounded(px(8.))
            .bg(t.bg_surface.to_gpui())
            .border_1()
            .border_color(t.border_subtle.to_gpui())
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.fg_primary.to_gpui())
                            .child("Tema visual"),
                    )
                    .child(theme_row),
            )
            .child(
                div()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(t.border_subtle.to_gpui())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.fg_primary.to_gpui())
                            .child("Atajos de teclado"),
                    )
                    .child(shortcut_list),
            );

        div()
            .id("welcome-viewport")
            .track_focus(&self.handles.editor)
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_hidden()
            .p(px(20.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(660.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(header)
                    .when_some(self.welcome_open_error.clone(), |col, err| {
                        col.child(
                            div()
                                .id("welcome-open-error")
                                .px(px(12.))
                                .py(px(8.))
                                .rounded(px(6.))
                                .bg(t.bg_subtle.to_gpui())
                                .border_1()
                                .border_color(t.status_danger.to_gpui())
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.))
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            svg()
                                                .path("icons/warning.svg")
                                                .size(px(14.))
                                                .text_color(t.status_danger.to_gpui()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(t.fg_primary.to_gpui())
                                                .child(SharedString::from(err)),
                                        ),
                                )
                                .child(self.render_small_button(
                                    "welcome-dismiss-error",
                                    "Descartar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                        this.welcome_open_error = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .when_some(
                        (!has_workspace)
                            .then(|| self.empty_workspace_notice.clone())
                            .flatten(),
                        |col, notice| {
                            col.child(
                                div()
                                    .px(px(10.))
                                    .py(px(6.))
                                    .rounded(px(4.))
                                    .bg(t.bg_subtle.to_gpui())
                                    .border_1()
                                    .border_color(t.border_subtle.to_gpui())
                                    .text_size(px(11.))
                                    .text_color(t.fg_muted.to_gpui())
                                    .child(SharedString::from(notice)),
                            )
                        },
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .child(actions_card)
                            .child(info_card),
                    ),
            )
            .into_any_element()
    }

    fn render_document_banner(
        &self,
        tab: &crate::tabs::DocumentTab,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = &self.theme.tokens;
        if tab.is_read_only_recovery
            && !matches!(
                tab.sync_state,
                DocumentSyncState::ExternalConflict { .. } | DocumentSyncState::SaveFailed { .. }
            )
        {
            let tab_id = tab.id;
            let rec_path = tab.relative_path.clone();
            return Some(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(6.))
                    .bg(t.bg_elevated.to_gpui())
                    .border_b_1()
                    .border_color(t.status_warning.to_gpui())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                svg()
                                    .path("icons/warning.svg")
                                    .size(px(14.))
                                    .text_color(t.status_warning.to_gpui()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.fg_primary.to_gpui())
                                    .child("Copia de recuperación (.nexo-save-*) en solo lectura. Puedes seleccionar y copiar sin modificar el archivo."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(self.render_small_button(
                                "rec-copy-text",
                                "Copiar todo",
                                false,
                                false,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    if let Some(ed) = this.editors.get(&tab_id) {
                                        let content = ed.read(cx).model.text().to_string();
                                        cx.write_to_clipboard(ClipboardItem::new_string(content));
                                        this.status_notice = Some(
                                            "Contenido de recuperación copiado al portapapeles."
                                                .into(),
                                        );
                                        cx.notify();
                                    }
                                }),
                            ))
                            .when_some(rec_path, |row, p| {
                                row.child(self.render_small_button(
                                    "rec-copy-path",
                                    "Copiar ruta",
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        let s = normalize_rel_display(&p);
                                        cx.write_to_clipboard(ClipboardItem::new_string(s.clone()));
                                        this.status_notice = Some(format!("Ruta copiada: {s}"));
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .into_any_element(),
            );
        }

        let (is_danger, message, recovery) = match &tab.sync_state {
            DocumentSyncState::ExternalConflict { message, recovery } => {
                (true, message.clone(), recovery.clone())
            }
            DocumentSyncState::SaveFailed {
                message, recovery, ..
            } => (true, message.clone(), recovery.clone()),
            _ => return None,
        };
        let accent = if is_danger {
            t.status_danger.to_gpui()
        } else {
            t.status_warning.to_gpui()
        };
        let tab_id = tab.id;
        let rec_copy = recovery.clone();
        let rec_open = recovery.clone();

        Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .bg(t.bg_elevated.to_gpui())
                .border_b_1()
                .border_color(accent)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(15.))
                                        .text_color(accent),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(SharedString::from(message)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(self.render_small_button(
                                    "banner-reload",
                                    "Recargar desde disco",
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        this.reload_tab_from_disk(tab_id, cx);
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "banner-retry",
                                    "Reintentar guardado",
                                    true,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        this.save_tab(tab_id, false, cx);
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "banner-keep",
                                    "Conservar buffer",
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        let dirty = this
                                            .editors
                                            .get(&tab_id)
                                            .is_some_and(|ed| ed.read(cx).model.is_dirty());
                                        this.tabs.keep_editor_version(tab_id, dirty);
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .when_some(recovery, |banner, rec| {
                    let rec_text = normalize_rel_display(&rec);
                    banner.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .text_size(px(11.))
                            .text_color(t.status_warning.to_gpui())
                            .child(SharedString::from(format!(
                                "Ruta de recuperación segura: {rec_text}"
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .when_some(rec_open, |row, p| {
                                        row.child(self.render_small_button(
                                            "banner-open-rec",
                                            "Abrir recuperación",
                                            false,
                                            false,
                                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                                this.open_workspace_file(p.clone(), true, true, cx);
                                            }),
                                        ))
                                    })
                                    .when_some(rec_copy, |row, p| {
                                        row.child(self.render_small_button(
                                            "banner-copy-rec",
                                            "Copiar ruta",
                                            false,
                                            false,
                                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                                let s = normalize_rel_display(&p);
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    s.clone(),
                                                ));
                                                this.status_notice =
                                                    Some(format!("Ruta copiada: {s}"));
                                                cx.notify();
                                            }),
                                        ))
                                    }),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_bottom_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let height = self.state.clamped_bottom_height();
        let active_tab = self.state.active_bottom_tab;

        let body = match active_tab {
            BottomTab::Problems => "0 errores, 0 advertencias.",
            BottomTab::Output => "Salida de servicios del workspace (A-010 listo).",
            BottomTab::Terminal => "Terminal no habilitada en esta compilación.",
            BottomTab::DebugConsole => "Consola de depuración DAP pendiente de C-051 / A-051.",
        };

        self.zone_frame(
            FocusZone::BottomPanel,
            div()
                .id("bottom-panel")
                .track_focus(&self.handles.bottom)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::BottomPanel;
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                )
                .h(px(height))
                .w_full()
                .flex()
                .flex_col()
                .bg(t.bg_surface.to_gpui()),
        )
        .child(
            div()
                .h(px(32.))
                .px(px(10.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .child(div().flex().flex_row().items_center().gap(px(4.)).children(
                    BottomTab::ALL.into_iter().enumerate().map(|(ix, tab)| {
                        let selected = tab == active_tab;
                        div()
                            .id(("bottom-tab", ix))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .bg(if selected {
                                t.bg_surface.to_gpui()
                            } else {
                                t.bg_subtle.to_gpui()
                            })
                            .text_color(if selected {
                                t.fg_primary.to_gpui()
                            } else {
                                t.fg_secondary.to_gpui()
                            })
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                    this.state.select_bottom_tab(tab);
                                    this.focus_active_zone(w, cx);
                                    cx.notify();
                                }),
                            )
                            .child(tab.label())
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .child(self.icon_toggle_button(
                            "bottom-maximize",
                            "icons/chevron-up.svg",
                            self.state.bottom_maximized,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.state.toggle_bottom_maximized();
                                this.focus_active_zone(w, cx);
                                cx.notify();
                            }),
                        ))
                        .child(self.icon_toggle_button(
                            "bottom-close",
                            "icons/close.svg",
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.state.toggle_bottom_panel();
                                this.focus_active_zone(w, cx);
                                cx.notify();
                            }),
                        )),
                ),
        )
        .child(
            if active_tab == BottomTab::Terminal
                && let Some(panel) = &self.terminal
            {
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(panel.clone())
            } else {
                div()
                    .flex_1()
                    .p(px(12.))
                    .text_size(px(12.))
                    .text_color(t.fg_secondary.to_gpui())
                    .child(body)
            },
        )
        .into_any_element()
    }

    fn render_secondary_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let width = self.state.clamped_secondary_width();

        self.zone_frame(
            FocusZone::SecondarySidebar,
            div()
                .id("secondary-sidebar")
                .track_focus(&self.handles.secondary)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::SecondarySidebar;
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                )
                .w(px(width))
                .h_full()
                .flex()
                .flex_col()
                .bg(t.bg_surface.to_gpui()),
        )
        .child(
            div()
                .h(px(32.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            svg()
                                .path("icons/ai-spark.svg")
                                .size(px(15.))
                                .text_color(t.accent_primary.to_gpui()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child("ASISTENTE IA"),
                        ),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(t.bg_canvas.to_gpui())
                        .text_size(px(11.))
                        .text_color(t.fg_muted.to_gpui())
                        .child("Listo (A-040)"),
                ),
        )
        .child(
            div()
                .flex_1()
                .p(px(12.))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(t.fg_secondary.to_gpui())
                        .child("Contexto explícito: sin archivos adjuntos.")
                        .child(
                            div()
                                .p(px(10.))
                                .rounded(px(6.))
                                .bg(t.bg_canvas.to_gpui())
                                .border_1()
                                .border_color(t.border_subtle.to_gpui())
                                .text_size(px(12.))
                                .text_color(t.fg_muted.to_gpui())
                                .child("Panel derecho preparado para conversación, diff por archivo y aprobaciones explícitas en Fase 4."),
                        ),
                )
                .child(
                    div()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(t.bg_canvas.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .text_size(px(12.))
                        .text_color(t.fg_muted.to_gpui())
                        .child("Prompt IA (disponible tras C-040 / A-040)"),
                ),
        )
        .into_any_element()
    }

    fn render_status_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let scale = window.scale_factor();
        let zone_focused = self.state.focus_zone == FocusZone::StatusBar;
        let active_tab = self.tabs.active_tab();
        let (ln, col, eol, dirty_label) = match self.active_editor() {
            Some(editor) => {
                let ed = editor.read(cx);
                let (ln, col) = ed.model.cursor_display_coords();
                let dirty_text = if active_tab.is_some_and(|t| t.is_saving) {
                    "Guardando…"
                } else if ed.model.is_read_only()
                    || active_tab.is_some_and(|t| t.is_read_only_recovery)
                {
                    "Solo lectura (Recuperación)"
                } else if ed.model.is_dirty() {
                    "Modificado"
                } else {
                    "Guardado"
                };
                (ln, col, ed.model.line_ending().label(), dirty_text)
            }
            None => (1, 1, "LF", "Sin archivo"),
        };

        let alert_count = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| {
                matches!(
                    tab.sync_state,
                    DocumentSyncState::ExternalConflict { .. }
                        | DocumentSyncState::SaveFailed { .. }
                )
            })
            .count();
        let workspace_label = self.workspace_display_name().to_string();

        div()
            .id("status-bar")
            .track_focus(&self.handles.status)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, w, cx| {
                    this.state.focus_zone = FocusZone::StatusBar;
                    this.focus_active_zone(w, cx);
                    cx.notify();
                }),
            )
            .h(px(STATUS_BAR_HEIGHT))
            .w_full()
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(t.bg_subtle.to_gpui())
            .border_t_1()
            .border_color(if zone_focused {
                t.border_focus.to_gpui()
            } else {
                t.border_subtle.to_gpui()
            })
            .text_size(px(11.))
            .text_color(t.fg_secondary.to_gpui())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("status-workspace-pill")
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(t.accent_primary.to_gpui())
                            .text_color(t.fg_inverse.to_gpui())
                            .cursor_pointer()
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                    cx.stop_propagation();
                                    this.open_folder_dialog(w, cx);
                                }),
                            )
                            .child(SharedString::from(workspace_label)),
                    )
                    .child(
                        div()
                            .id("status-alerts-pill")
                            .cursor_pointer()
                            .text_color(if alert_count > 0 {
                                t.status_danger.to_gpui()
                            } else {
                                t.fg_secondary.to_gpui()
                            })
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                    cx.stop_propagation();
                                    this.focus_next_alert_tab(w, cx);
                                }),
                            )
                            .child(if alert_count == 0 {
                                SharedString::from("0 conflictos · 0 errores")
                            } else {
                                SharedString::from(format!("{alert_count} conflicto(s)/error"))
                            }),
                    )
                    .child(format!("Foco: {}", self.state.focus_zone.label()))
                    .when_some(self.status_notice.clone(), |bar, notice| {
                        bar.child(
                            div()
                                .text_color(t.fg_primary.to_gpui())
                                .child(SharedString::from(notice)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(format!("Ln {ln}, Col {col}"))
                    .child(eol)
                    .child("UTF-8")
                    .child(self.render_live_server_status_pill(cx))
                    .child(self.render_formatter_status_pill(cx))
                    .child(dirty_label)
                    .child(format!("DPI {:.0}%", scale * 100.0))
                    .child(
                        div()
                            .id("status-theme-pill")
                            .cursor_pointer()
                            .hover(|s| s.text_color(t.fg_primary.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.cycle_theme(cx);
                                }),
                            )
                            .child(SharedString::from(self.theme.name.clone())),
                    ),
            )
    }

    fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        type MenuClickHandler = Box<dyn Fn(&MouseUpEvent, &mut Window, &mut App) + 'static>;
        let menu = self.context_menu.clone()?;
        let t = &self.theme.tokens;

        let make_entry = |id: &'static str, label: &'static str, on_click: MenuClickHandler| {
            div()
                .id(id)
                .px(px(10.))
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(t.fg_primary.to_gpui())
                .hover(|s| s.bg(t.bg_hover.to_gpui()))
                .on_mouse_up(MouseButton::Left, on_click)
                .child(label)
        };

        let mut list = div()
            .w(px(210.))
            .p(px(4.))
            .rounded(px(6.))
            .bg(t.bg_elevated.to_gpui())
            .border_1()
            .border_color(t.border_strong.to_gpui())
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            );

        match menu.target {
            ContextMenuTarget::ExplorerRow { path, kind } => {
                let p_open = path.clone();
                let p_parent = if kind == WorkspaceEntryKind::Directory {
                    path.clone()
                } else {
                    path.parent().unwrap_or(Path::new("")).to_path_buf()
                };
                let p_new_file = p_parent.clone();
                let p_new_dir = p_parent.clone();
                let p_rename = path.clone();
                let p_remove = path.clone();
                let p_copy = path.clone();
                list = list
                    .child(make_entry(
                        "ctx-open",
                        if kind == WorkspaceEntryKind::Directory {
                            "Expandir / Contraer"
                        } else {
                            "Abrir en pestaña"
                        },
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.activate_explorer_row(p_open.clone(), kind, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-new-file",
                        "Nuevo archivo…",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.open_explorer_create_dialog(p_new_file.clone(), false, w, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-new-folder",
                        "Nueva carpeta…",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.open_explorer_create_dialog(p_new_dir.clone(), true, w, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-rename",
                        "Renombrar…",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.prepare_explorer_target_dialog(p_rename.clone(), false, w, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-remove",
                        "Eliminar…",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.prepare_explorer_target_dialog(p_remove.clone(), true, w, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-copy-path",
                        "Copiar ruta",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            let rel = normalize_rel_display(&p_copy);
                            cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                            this.status_notice = Some(format!("Ruta copiada: {rel}"));
                            cx.notify();
                        })),
                    ));
            }
            ContextMenuTarget::RecoverySnapshot { previous_path } => {
                let p_open = previous_path.clone();
                let p_copy = previous_path.clone();
                list = list
                    .child(make_entry(
                        "ctx-rec-open",
                        "Abrir copia (solo lectura)",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.open_workspace_file(p_open.clone(), true, true, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-rec-copy",
                        "Copiar ruta de recuperación",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            let rel = normalize_rel_display(&p_copy);
                            cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                            this.status_notice = Some(format!("Ruta copiada: {rel}"));
                            cx.notify();
                        })),
                    ));
            }
            ContextMenuTarget::DocumentTab { tab_id } => {
                list = list
                    .child(make_entry(
                        "ctx-tab-save",
                        "Guardar (Ctrl+S)",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.save_tab(tab_id, false, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-tab-reload",
                        "Recargar desde disco",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.reload_tab_from_disk(tab_id, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-tab-close",
                        "Cerrar (Ctrl+W)",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.request_close_tab(tab_id, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-tab-close-others",
                        "Cerrar otras pestañas",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.close_other_tabs(tab_id, cx);
                        })),
                    ));
            }
        }

        Some(
            div()
                .id("context-menu-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.context_menu = None;
                        cx.notify();
                    }),
                )
                .child(deferred(
                    div()
                        .absolute()
                        .left(menu.position.x)
                        .top(menu.position.y)
                        .child(list),
                ))
                .into_any_element(),
        )
    }

    fn current_palette_entries(&self) -> Vec<PaletteEntry> {
        let open_paths: Vec<PathBuf> = self
            .tabs
            .tabs
            .iter()
            .filter_map(|t| t.relative_path.clone())
            .collect();
        self.palette
            .filtered_entries(&self.quick_open_files, &open_paths, self.backend.is_some())
    }

    fn activate_palette_entry(
        &mut self,
        entry: PaletteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match entry {
            PaletteEntry::File { relative_path, .. } => {
                self.palette.close();
                let ro = path_is_inside_recovery(&relative_path);
                self.open_workspace_file(relative_path, ro, true, cx);
                self.focus_active_zone(window, cx);
            }
            PaletteEntry::Command { spec } => {
                self.execute_command(spec.id, window, cx);
            }
        }
    }

    fn on_palette_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.palette.is_open() {
            return;
        }
        let entries = self.current_palette_entries();
        let total = entries.len();
        let mods = ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.palette.close();
                self.focus_active_zone(window, cx);
                cx.notify();
            }
            "up" => {
                cx.stop_propagation();
                self.palette.move_selection(-1, total);
                cx.notify();
            }
            "down" => {
                cx.stop_propagation();
                self.palette.move_selection(1, total);
                cx.notify();
            }
            "pageup" => {
                cx.stop_propagation();
                self.palette.move_selection(-8, total);
                cx.notify();
            }
            "pagedown" => {
                cx.stop_propagation();
                self.palette.move_selection(8, total);
                cx.notify();
            }
            "enter" => {
                cx.stop_propagation();
                let idx = self.palette.selected.min(total.saturating_sub(1));
                if let Some(entry) = entries.into_iter().nth(idx) {
                    self.activate_palette_entry(entry, window, cx);
                }
            }
            "backspace" => {
                cx.stop_propagation();
                self.palette.backspace();
                cx.notify();
            }
            "v" if mods.control && !mods.alt && !mods.platform => {
                cx.stop_propagation();
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        self.palette.push_str(&clean);
                        cx.notify();
                    }
                }
            }
            _ => {
                if !mods.control
                    && !mods.alt
                    && !mods.platform
                    && let Some(ch) = &ev.keystroke.key_char
                    && !ch.is_empty()
                    && !ch.chars().any(char::is_control)
                {
                    cx.stop_propagation();
                    self.palette.push_str(ch);
                    cx.notify();
                }
            }
        }
    }

    fn render_palette_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.palette.is_open() {
            return None;
        }
        let t = &self.theme.tokens;
        let entries = self.current_palette_entries();
        let selected_idx = self.palette.selected.min(entries.len().saturating_sub(1));
        let is_cmd = self.palette.mode == PaletteMode::CommandPalette;
        let placeholder = if is_cmd {
            "Escribe un comando para ejecutar…"
        } else {
            "Escribe parte de la ruta del archivo (> para comandos)…"
        };
        let mode_badge = if is_cmd {
            "Comandos · Ctrl+Shift+P / F1"
        } else {
            "Quick Open · Ctrl+P"
        };

        let mut list = div()
            .flex()
            .flex_col()
            .max_h(px(340.))
            .overflow_hidden()
            .py(px(4.));

        if entries.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(t.fg_muted.to_gpui())
                    .child(if !is_cmd && self.backend.is_none() {
                        "Abre una carpeta de workspace (Ctrl+O) para listar archivos."
                    } else {
                        "Sin coincidencias para el filtro actual."
                    }),
            );
        } else {
            for (ix, entry) in entries.into_iter().take(12).enumerate() {
                let is_sel = ix == selected_idx;
                let entry_click = entry.clone();
                let (icon_path, title, subtitle, shortcut, icon_color) = match entry {
                    PaletteEntry::File {
                        display_name,
                        display_path,
                        is_open,
                        ..
                    } => (
                        icon_for_filename(&display_name),
                        display_name,
                        if is_open {
                            format!("{display_path} · abierto")
                        } else {
                            display_path
                        },
                        String::new(),
                        if is_open {
                            t.accent_primary.to_gpui()
                        } else {
                            t.fg_secondary.to_gpui()
                        },
                    ),
                    PaletteEntry::Command { spec } => (
                        "icons/nexo-mark.svg",
                        format!("{}: {}", spec.category, spec.label),
                        String::new(),
                        spec.shortcut.to_string(),
                        t.accent_primary.to_gpui(),
                    ),
                };

                list = list.child(
                    div()
                        .id(("palette-row", ix))
                        .px(px(12.))
                        .py(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .cursor_pointer()
                        .bg(if is_sel {
                            t.bg_selection.to_gpui()
                        } else {
                            t.bg_elevated.to_gpui()
                        })
                        .hover(|s| s.bg(t.bg_hover.to_gpui()))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                cx.stop_propagation();
                                this.activate_palette_entry(entry_click.clone(), w, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .min_w(px(0.))
                                .child(svg().path(icon_path).size(px(14.)).text_color(icon_color))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(SharedString::from(title)),
                                )
                                .when(!subtitle.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.fg_muted.to_gpui())
                                            .child(SharedString::from(subtitle)),
                                    )
                                }),
                        )
                        .when(!shortcut.is_empty(), |row| {
                            row.child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(t.bg_subtle.to_gpui())
                                    .border_1()
                                    .border_color(t.border_subtle.to_gpui())
                                    .text_size(px(10.))
                                    .text_color(t.fg_secondary.to_gpui())
                                    .child(SharedString::from(shortcut)),
                            )
                        }),
                );
            }
        }

        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .flex_col()
                .items_center()
                .pt(px(52.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.palette.close();
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("palette-card")
                        .key_context("NexoPalette")
                        .track_focus(&self.handles.palette)
                        .w(px(560.))
                        .max_w_full()
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_focus.to_gpui())
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                            }),
                        )
                        .on_key_down(cx.listener(Self::on_palette_key_down))
                        .child(
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .border_b_1()
                                .border_color(t.border_subtle.to_gpui())
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.))
                                        .when(is_cmd, |row| {
                                            row.child(
                                                div()
                                                    .text_size(px(13.))
                                                    .text_color(t.accent_primary.to_gpui())
                                                    .child(">"),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .text_color(if self.palette.query.is_empty() {
                                                    t.fg_muted.to_gpui()
                                                } else {
                                                    t.fg_primary.to_gpui()
                                                })
                                                .child(if self.palette.query.is_empty() {
                                                    SharedString::from(placeholder)
                                                } else {
                                                    SharedString::from(format!(
                                                        "{}|",
                                                        self.palette.query
                                                    ))
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(t.bg_subtle.to_gpui())
                                        .text_size(px(10.))
                                        .text_color(t.fg_muted.to_gpui())
                                        .child(mode_badge),
                                ),
                        )
                        .child(list),
                )
                .into_any_element(),
        )
    }

    fn render_switch_prompt_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.switch_prompt.clone()?;
        let t = &self.theme.tokens;
        let has_saving = !prompt.saving_tabs.is_empty();
        let target_discard = prompt.target_dir.clone();
        let target_save = prompt.target_dir.clone();
        let count = prompt.dirty_titles.len();
        let preview_names = prompt.dirty_titles.join(", ");

        Some(
            div()
                .id("switch-workspace-modal")
                .absolute()
                .inset_0()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .w(px(460.))
                        .max_w_full()
                        .p(px(16.))
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(18.))
                                        .text_color(t.status_warning.to_gpui()),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(format!(
                                            "Cambiar de carpeta con {count} documento(s) sin guardar"
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child(if has_saving {
                                    "Hay operaciones de guardado en curso. Espera a que terminen o descarta antes de cambiar de workspace.".to_string()
                                } else {
                                    format!(
                                        "Pendientes en el workspace actual: {preview_names}. Destino: {}",
                                        prompt.target_dir.display()
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(self.render_small_button(
                                    "switch-cancel",
                                    "Cancelar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                        this.switch_prompt = None;
                                        this.focus_active_zone(w, cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "switch-discard",
                                    "Descartar y abrir",
                                    false,
                                    true,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        this.begin_load_workspace(
                                            target_discard.clone(),
                                            true,
                                            cx,
                                        );
                                    }),
                                ))
                                .when(!has_saving, |row| {
                                    row.child(self.render_small_button(
                                        "switch-save-all",
                                        "Guardar todo y abrir",
                                        true,
                                        false,
                                        cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                            this.begin_save_all_and_switch(target_save.clone(), cx);
                                        }),
                                    ))
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_exit_prompt_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.exit_coord.prompt.clone()?;
        let t = &self.theme.tokens;
        let is_persist_err = prompt.persist_error.is_some();
        let has_saving = !prompt.saving_tabs.is_empty();
        let count = prompt.dirty_titles.len();
        let preview_names = prompt.dirty_titles.join(", ");

        Some(
            div()
                .id("exit-guard-modal")
                .key_context("NexoModal")
                .track_focus(&self.handles.modal)
                .absolute()
                .inset_0()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                    cx.stop_propagation();
                    if ev.keystroke.key.as_str() == "escape" {
                        this.exit_coord.prompt = None;
                        this.exit_coord.save_all_pending = false;
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .w(px(460.))
                        .max_w_full()
                        .p(px(16.))
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(18.))
                                        .text_color(if is_persist_err {
                                            t.status_danger.to_gpui()
                                        } else {
                                            t.status_warning.to_gpui()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(if is_persist_err {
                                            "No se pudo persistir la sesión antes de salir"
                                                .to_string()
                                        } else {
                                            format!(
                                                "Salir de Nexo IDE con {count} documento(s) pendientes"
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child(if let Some(err) = prompt.persist_error {
                                    err
                                } else if has_saving {
                                    "Hay guardados en curso. Espera a que terminen o descarta antes de cerrar.".to_string()
                                } else {
                                    format!("Modificaciones sin guardar: {preview_names}.")
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(self.render_small_button(
                                    "exit-cancel",
                                    "Cancelar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                        this.exit_coord.prompt = None;
                                        this.exit_coord.save_all_pending = false;
                                        this.focus_active_zone(w, cx);
                                        cx.notify();
                                    }),
                                ))
                                .when(is_persist_err, |row| {
                                    row.child(self.render_small_button(
                                        "exit-force-quit",
                                        "Salir sin guardar sesión",
                                        false,
                                        true,
                                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                            let runtime = this.runtime_snapshot();
                                            let editors = &this.editors;
                                            match this.exit_coord.exit_without_saving_session(
                                                runtime,
                                                &this.tabs,
                                                |id| Self::inspect_editor_map(editors, id, cx),
                                            ) {
                                                Ok(ExitStep::QuitNow) => cx.quit(),
                                                Ok(_) => cx.notify(),
                                                Err(reason) => {
                                                    this.status_notice = Some(reason.into());
                                                    this.focus_active_zone(w, cx);
                                                    cx.notify();
                                                }
                                            }
                                        }),
                                    ))
                                    .child(self.render_small_button(
                                        "exit-retry-persist",
                                        "Reintentar y salir",
                                        true,
                                        false,
                                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                            let runtime = this.runtime_snapshot();
                                            let editors = &this.editors;
                                            match this.exit_coord.retry_persist_and_exit(
                                                runtime,
                                                &this.tabs,
                                                |id| Self::inspect_editor_map(editors, id, cx),
                                            ) {
                                                Ok(ExitStep::StartPersistDrain { .. }) => {
                                                    this.start_exit_persist_drain(cx);
                                                }
                                                Ok(ExitStep::QuitNow) => cx.quit(),
                                                Ok(ExitStep::KeepOpen) => cx.notify(),
                                                Err(reason) => {
                                                    this.status_notice = Some(reason.into());
                                                    this.focus_active_zone(w, cx);
                                                    cx.notify();
                                                }
                                            }
                                        }),
                                    ))
                                })
                                .when(!is_persist_err, |row| {
                                    row.child(self.render_small_button(
                                        "exit-discard",
                                        "Descartar y salir",
                                        false,
                                        true,
                                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                            let runtime = this.runtime_snapshot();
                                            let editors = &this.editors;
                                            let _ = this.exit_coord.authorize_discard_and_exit(
                                                runtime,
                                                &this.tabs,
                                                |id| Self::inspect_editor_map(editors, id, cx),
                                            );
                                            this.start_exit_persist_drain(cx);
                                        }),
                                    ))
                                    .when(!has_saving, |r| {
                                        r.child(self.render_small_button(
                                            "exit-save-all",
                                            "Guardar todo y salir",
                                            true,
                                            false,
                                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                                this.begin_save_all_and_exit(cx);
                                            }),
                                        ))
                                    })
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_close_prompt_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.tabs.close_prompt.clone()?;
        let t = &self.theme.tokens;
        let tab_id = prompt.tab_id;

        Some(
            div()
                .id("close-dirty-modal")
                .absolute()
                .inset_0()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .w(px(400.))
                        .max_w_full()
                        .p(px(16.))
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(18.))
                                        .text_color(t.status_warning.to_gpui()),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(SharedString::from(if prompt.save_in_flight {
                                            format!("Guardado en curso en {}", prompt.title)
                                        } else {
                                            format!("¿Guardar cambios en {}?", prompt.title)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child(if prompt.save_in_flight {
                                    "Existe un guardado asíncrono pendiente. Espera a que termine o fuerza el cierre descartando el seguimiento."
                                } else {
                                    "Si cierras sin guardar, perderás las modificaciones pendientes en el editor."
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(self.render_small_button(
                                    "modal-cancel",
                                    "Cancelar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                        this.tabs.cancel_close_prompt();
                                        this.focus_active_zone(w, cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "modal-discard",
                                    if prompt.save_in_flight {
                                        "Cerrar sin esperar"
                                    } else {
                                        "No guardar"
                                    },
                                    false,
                                    true,
                                    cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                        this.force_close_tab(tab_id, cx);
                                        this.focus_active_zone(w, cx);
                                    }),
                                ))
                                .when(!prompt.save_in_flight, |row| {
                                    row.child(self.render_small_button(
                                        "modal-save",
                                        "Guardar",
                                        true,
                                        false,
                                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                            this.tabs.cancel_close_prompt();
                                            this.save_tab(tab_id, true, cx);
                                            this.focus_active_zone(w, cx);
                                        }),
                                    ))
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    fn affected_dirty_or_inflight_message(&self, target: &Path, cx: &App) -> Option<String> {
        if self.is_workspace_or_exit_transition_active() {
            return Some(
                "Hay un cambio de workspace o cierre de aplicación en curso; espera a que finalice."
                    .into(),
            );
        }
        if self.active_explorer_mutation.is_some() {
            return Some("Espera a que finalice la mutación del explorador en curso.".into());
        }
        if let Some(msg) = check_ambiguous_explorer_paths(&self.tabs, target) {
            return Some(msg);
        }
        if self.tabs.has_pending_open_matching(target) {
            return Some(format!(
                "Espera a que finalice la apertura pendiente en '{}'.",
                normalize_rel_display(target)
            ));
        }
        for tab in &self.tabs.tabs {
            if tab.is_read_only_recovery {
                continue;
            }
            let Some(rel) = tab.relative_path.as_ref() else {
                continue;
            };
            if !TabManager::path_matches_or_descendant(rel, target) {
                continue;
            }
            if tab.is_saving || tab.active_save_seq.is_some() || tab.active_reload_seq.is_some() {
                return Some(format!(
                    "Espera a que finalice la operación pendiente en '{}'.",
                    normalize_rel_display(rel)
                ));
            }
            if Self::inspect_editor_map(&self.editors, tab.id, cx).1 {
                return Some(format!(
                    "Guarda o descarta los cambios sin guardar en '{}' antes de continuar.",
                    normalize_rel_display(rel)
                ));
            }
        }
        None
    }

    fn count_affected_tabs(&self, target: &Path) -> usize {
        self.tabs
            .tabs
            .iter()
            .filter(|t| {
                !t.is_read_only_recovery
                    && t.relative_path
                        .as_ref()
                        .is_some_and(|p| TabManager::path_matches_or_descendant(p, target))
            })
            .count()
    }

    fn open_explorer_create_dialog(
        &mut self,
        parent: PathBuf,
        folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_workspace_or_exit_transition_active() {
            self.status_notice = Some(
                "Hay un cambio de workspace o cierre de aplicación en curso; espera a que finalice."
                    .into(),
            );
            cx.notify();
            return;
        }
        let Some(backend) = self.backend.clone() else {
            self.open_folder_dialog(window, cx);
            return;
        };
        if backend.explorer_mutations().is_none() {
            self.status_notice =
                Some("El backend actual no soporta mutaciones del explorador.".into());
            cx.notify();
            return;
        }
        self.explorer_op_seq += 1;
        let op_seq = self.explorer_op_seq;
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        let task = cx.background_spawn(async move {
            let mutations = backend.explorer_mutations().ok_or_else(|| {
                "El backend actual no soporta mutaciones del explorador.".to_string()
            })?;
            ExplorerDialogKind::prepare_create(mutations, expected_ws.0, parent, folder)
                .map_err(|err| describe_explorer_mutation_error(&err))
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|app| {
                let _ = window_handle.update(app, |_, window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if !view.is_workspace_current(expected_ws)
                            || op_seq != view.explorer_op_seq
                            || view.is_workspace_or_exit_transition_active()
                            || view.active_explorer_mutation.is_some()
                        {
                            return;
                        }
                        match result {
                            Ok(kind) => {
                                view.explorer_input.update(cx, |input, cx| {
                                    input.set_text(String::new(), false, cx);
                                });
                                view.explorer_dialog = Some(ExplorerDialogState::new(kind));
                                view.explorer_input.read(cx).focus_handle(cx).focus(window);
                            }
                            Err(message) => view.status_notice = Some(message),
                        }
                        cx.notify();
                    });
                });
            });
        })
        .detach();
    }

    fn prepare_explorer_target_dialog(
        &mut self,
        path: PathBuf,
        is_remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        if backend.explorer_mutations().is_none() {
            self.status_notice =
                Some("El backend actual no soporta mutaciones del explorador.".into());
            cx.notify();
            return;
        }
        if let Some(msg) = self.affected_dirty_or_inflight_message(&path, cx) {
            self.status_notice = Some(msg);
            cx.notify();
            return;
        }
        self.explorer_op_seq += 1;
        let op_seq = self.explorer_op_seq;
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        let inspect_path = path.clone();
        let task = cx.background_spawn(async move {
            let muts = backend.explorer_mutations().ok_or_else(|| {
                "El backend actual no soporta mutaciones del explorador.".to_string()
            })?;
            muts.inspect_explorer_target(expected_ws.0, &inspect_path)
                .map_err(|err| describe_explorer_mutation_error(&err))
        });
        let focus_handle = self.explorer_dialog_focus.clone();
        let explorer_input = self.explorer_input.clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = cx.update(|app| {
                let _ = window_handle.update(app, |_, window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if !view.is_workspace_current(expected_ws) || op_seq != view.explorer_op_seq
                        {
                            return;
                        }
                        match res {
                            Ok(target) => {
                                if let Some(msg) =
                                    view.affected_dirty_or_inflight_message(&target.path, cx)
                                {
                                    view.status_notice = Some(msg);
                                    cx.notify();
                                    return;
                                }
                                let kind = if is_remove {
                                    let affected_tabs = view.count_affected_tabs(&target.path);
                                    ExplorerDialogKind::ConfirmRemove {
                                        target,
                                        affected_tabs,
                                    }
                                } else {
                                    ExplorerDialogKind::Rename { target }
                                };
                                let state = ExplorerDialogState::new(kind);
                                let is_text = state.is_text_input();
                                let initial = state.input.clone();
                                view.explorer_dialog = Some(state);
                                if is_text {
                                    explorer_input
                                        .update(cx, |inp, cx| inp.set_text(initial, true, cx));
                                    explorer_input.read(cx).focus_handle(cx).focus(window);
                                } else {
                                    focus_handle.focus(window);
                                }
                                cx.notify();
                            }
                            Err(msg) => {
                                view.status_notice = Some(msg);
                                cx.notify();
                            }
                        }
                    });
                });
            });
        })
        .detach();
    }

    fn confirm_explorer_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_workspace_or_exit_transition_active() {
            if let Some(d) = self.explorer_dialog.as_mut() {
                d.error =
                    Some("Hay un cambio de workspace o cierre de aplicación en curso.".into());
            }
            cx.notify();
            return;
        }
        if self.active_explorer_mutation.is_some() {
            if let Some(d) = self.explorer_dialog.as_mut() {
                d.error = Some("Espera a que finalice la mutación del explorador en curso.".into());
            }
            cx.notify();
            return;
        }
        let live_input = self.explorer_input.read(cx).text().to_string();
        let Some(dlg) = self.explorer_dialog.as_mut() else {
            return;
        };
        if dlg.busy {
            return;
        }
        if dlg.is_text_input() {
            dlg.input = live_input;
        }
        let segments = match validate_explorer_input(&dlg.kind, &dlg.input) {
            Ok(segs) => segs,
            Err(msg) => {
                dlg.error = Some(msg);
                cx.notify();
                return;
            }
        };
        let kind = dlg.kind.clone();
        match &kind {
            ExplorerDialogKind::CreateFile { parent, .. }
            | ExplorerDialogKind::CreateFolder { parent, .. } => {
                let mut check_path = parent.clone();
                if !check_path.as_os_str().is_empty()
                    && let Some(msg) = check_ambiguous_explorer_paths(&self.tabs, &check_path)
                {
                    if let Some(d) = self.explorer_dialog.as_mut() {
                        d.error = Some(msg);
                    }
                    cx.notify();
                    return;
                }
                for seg in &segments {
                    check_path = if check_path.as_os_str().is_empty() {
                        PathBuf::from(seg)
                    } else {
                        check_path.join(seg)
                    };
                    if let Some(msg) = check_ambiguous_explorer_paths(&self.tabs, &check_path) {
                        if let Some(d) = self.explorer_dialog.as_mut() {
                            d.error = Some(msg);
                        }
                        cx.notify();
                        return;
                    }
                }
            }
            ExplorerDialogKind::Rename { target } => {
                if let Some(msg) = self.affected_dirty_or_inflight_message(&target.path, cx) {
                    if let Some(d) = self.explorer_dialog.as_mut() {
                        d.error = Some(msg);
                    }
                    cx.notify();
                    return;
                }
                if let Some(new_name) = segments.first() {
                    let parent = target.path.parent().unwrap_or(Path::new(""));
                    let dest = if parent.as_os_str().is_empty() {
                        PathBuf::from(new_name)
                    } else {
                        parent.join(new_name)
                    };
                    if let Some(msg) =
                        check_ambiguous_explorer_rename(&self.tabs, &target.path, &dest)
                    {
                        if let Some(d) = self.explorer_dialog.as_mut() {
                            d.error = Some(msg);
                        }
                        cx.notify();
                        return;
                    }
                }
            }
            ExplorerDialogKind::ConfirmRemove { target, .. } => {
                if let Some(msg) = self.affected_dirty_or_inflight_message(&target.path, cx) {
                    if let Some(d) = self.explorer_dialog.as_mut() {
                        d.error = Some(msg);
                    }
                    cx.notify();
                    return;
                }
            }
        }
        let Some(backend) = self.backend.clone() else {
            self.explorer_dialog = None;
            cx.notify();
            return;
        };
        if let Some(d) = self.explorer_dialog.as_mut() {
            d.busy = true;
            d.error = None;
        }
        self.explorer_op_seq += 1;
        let op_seq = self.explorer_op_seq;
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);

        let mut locked_paths = Vec::new();
        let mut tab_snapshots = HashMap::new();
        match &kind {
            ExplorerDialogKind::CreateFile { parent, .. }
            | ExplorerDialogKind::CreateFolder { parent, .. } => {
                if let Some(first) = segments.first() {
                    let p = if parent.as_os_str().is_empty() {
                        PathBuf::from(first)
                    } else {
                        parent.join(first)
                    };
                    locked_paths.push(p);
                }
            }
            ExplorerDialogKind::Rename { target } => {
                locked_paths.push(target.path.clone());
                if let Some(new_name) = segments.first() {
                    let parent = target.path.parent().unwrap_or(Path::new(""));
                    let dest = if parent.as_os_str().is_empty() {
                        PathBuf::from(new_name)
                    } else {
                        parent.join(new_name)
                    };
                    locked_paths.push(dest);
                }
                for tab in &self.tabs.tabs {
                    if !tab.is_read_only_recovery
                        && tab.relative_path.as_ref().is_some_and(|p| {
                            TabManager::path_matches_or_descendant(p, &target.path)
                        })
                    {
                        let rev = Self::inspect_editor_map(&self.editors, tab.id, cx).0;
                        tab_snapshots.insert(tab.id, (tab.model_generation, rev));
                    }
                }
            }
            ExplorerDialogKind::ConfirmRemove { target, .. } => {
                locked_paths.push(target.path.clone());
                for tab in &self.tabs.tabs {
                    if !tab.is_read_only_recovery
                        && tab.relative_path.as_ref().is_some_and(|p| {
                            TabManager::path_matches_or_descendant(p, &target.path)
                        })
                    {
                        let rev = Self::inspect_editor_map(&self.editors, tab.id, cx).0;
                        tab_snapshots.insert(tab.id, (tab.model_generation, rev));
                    }
                }
            }
        }
        self.active_explorer_mutation = Some(ActiveExplorerMutation {
            workspace: expected_ws,
            op_seq,
            locked_paths,
            tab_snapshots: tab_snapshots.clone(),
        });
        cx.notify();

        let task = cx.background_spawn(async move {
            let Some(muts) = backend.explorer_mutations() else {
                return crate::explorer_mutations_ui::ExplorerBatchOutcome {
                    created: Vec::new(),
                    failed_path: None,
                    final_result: Err(
                        nexo_contracts::explorer::ExplorerMutationError::UnsupportedEntry,
                    ),
                };
            };
            execute_explorer_mutation_batch(muts, expected_ws.0, kind, segments)
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = cx.update(|app| {
                let _ = window_handle.update(app, |_, window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        let current_ws = view.current_workspace_token();
                        let Some(active) = take_explorer_mutation_on_completion(
                            &mut view.active_explorer_mutation,
                            current_ws,
                            view.explorer_op_seq,
                            expected_ws,
                            op_seq,
                        ) else {
                            cx.notify();
                            return;
                        };
                        let active_snapshots = active.tab_snapshots;
                        match outcome.final_result {
                            Ok(mutation_res) => {
                                if outcome.created.len() > 1 {
                                    let extra = outcome.created.len() - 1;
                                    for partial in outcome.created.into_iter().take(extra) {
                                        view.apply_explorer_mutation_result(
                                            partial,
                                            &active_snapshots,
                                            cx,
                                        );
                                    }
                                }
                                view.explorer_dialog = None;
                                view.apply_explorer_mutation_result(
                                    mutation_res,
                                    &active_snapshots,
                                    cx,
                                );
                                view.focus_active_zone(window, cx);
                                cx.notify();
                            }
                            Err(ref err) => {
                                let msg = format_explorer_batch_error_message(&outcome, err);
                                let had_partial = !outcome.created.is_empty();
                                for partial in outcome.created {
                                    view.apply_explorer_mutation_result(
                                        partial,
                                        &active_snapshots,
                                        cx,
                                    );
                                }
                                if let Some(d) = view.explorer_dialog.as_mut() {
                                    d.busy = false;
                                    d.error = Some(msg.clone());
                                }
                                view.status_notice = Some(msg);
                                if had_partial
                                    || matches!(
                                        err,
                                        nexo_contracts::explorer::ExplorerMutationError::Conflict
                                            | nexo_contracts::explorer::ExplorerMutationError::NotFound
                                            | nexo_contracts::explorer::ExplorerMutationError::AlreadyExists
                                    )
                                {
                                    view.refresh_explorer_dir(PathBuf::new(), cx);
                                    view.refresh_quick_open_index(cx);
                                }
                                cx.notify();
                            }
                        }
                    });
                });
            });
        })
        .detach();
    }

    fn apply_explorer_mutation_result(
        &mut self,
        res: nexo_contracts::explorer::ExplorerMutationResult,
        tab_snapshots: &HashMap<TabId, (u64, Revision)>,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        if res.workspace != backend.workspace_id() {
            return;
        }
        match res.change {
            ExplorerChange::Created { path, kind, .. } => {
                self.explorer.invalidate_dir_and_descendants(&path);
                self.explorer.expand_ancestors(&path);
                let parent = path.parent().unwrap_or(Path::new("")).to_path_buf();
                self.refresh_explorer_dir(PathBuf::new(), cx);
                if !parent.as_os_str().is_empty() {
                    self.refresh_explorer_dir(parent, cx);
                }
                self.refresh_quick_open_index(cx);
                self.explorer.selected_path = Some(path.clone());
                self.status_notice = Some(format!("Creado: {}", normalize_rel_display(&path)));
                if kind == ExplorerEntryKind::File {
                    self.open_workspace_file(path, false, false, cx);
                }
            }
            ExplorerChange::Renamed { from, to, .. } => {
                self.tabs.apply_explorer_rename_matching(&from, &to, |tab| {
                    tab_snapshots
                        .get(&tab.id)
                        .is_some_and(|&(doc_gen, _)| tab.model_generation == doc_gen)
                });
                self.explorer.apply_rename(&from, &to);
                self.sync_active_syntax(cx);
                let parent = to.parent().unwrap_or(Path::new("")).to_path_buf();
                self.refresh_explorer_dir(parent, cx);
                self.refresh_quick_open_index(cx);
                self.schedule_persist_state(cx);
                self.status_notice = Some(format!(
                    "Renombrado: {} → {}",
                    normalize_rel_display(&from),
                    normalize_rel_display(&to)
                ));
            }
            ExplorerChange::Removed { path, recovery, .. } => {
                let (closed_ids, preserved) =
                    self.tabs.close_clean_tabs_for_removed(&path, |tab| {
                        if tab.is_saving
                            || tab.active_save_seq.is_some()
                            || tab.active_reload_seq.is_some()
                        {
                            return false;
                        }
                        let (live_rev, live_dirty) =
                            Self::inspect_editor_map(&self.editors, tab.id, cx);
                        if live_dirty {
                            return false;
                        }
                        match tab_snapshots.get(&tab.id) {
                            Some(&(doc_gen, rev)) => {
                                tab.model_generation == doc_gen && live_rev == rev
                            }
                            None => false,
                        }
                    });
                for id in closed_ids {
                    self.editors.remove(&id);
                }
                self.sync_active_syntax(cx);
                self.explorer.apply_remove(&path);
                let parent = path.parent().unwrap_or(Path::new("")).to_path_buf();
                self.refresh_explorer_dir(parent, cx);
                self.refresh_quick_open_index(cx);
                self.schedule_persist_state(cx);
                self.status_notice = Some(if preserved > 0 {
                    format!(
                        "Movido a recuperación local: {} (se conservaron {preserved} pestaña(s) con cambios posteriores sin guardar)",
                        normalize_rel_display(&recovery)
                    )
                } else {
                    format!(
                        "Movido a recuperación local: {}",
                        normalize_rel_display(&recovery)
                    )
                });
            }
        }
    }

    fn on_explorer_dialog_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dlg) = self.explorer_dialog.as_ref() else {
            return;
        };
        match ev.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                if !dlg.busy {
                    self.explorer_dialog = None;
                    self.focus_active_zone(window, cx);
                    cx.notify();
                }
            }
            "enter" => {
                cx.stop_propagation();
                self.confirm_explorer_dialog(window, cx);
            }
            _ => {}
        }
    }

    fn request_format_tab(
        &mut self,
        tab_id: TabId,
        save_after: bool,
        close_after_save: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.formatter.clone() else {
            let msg = "No hay proveedor de formato configurado (Prettier/Biome).".to_string();
            self.formatter_ui.last_error = Some(msg.clone());
            self.status_notice = Some(msg);
            if save_after {
                self.save_tab_direct(tab_id, close_after_save, cx);
            } else {
                cx.notify();
            }
            return;
        };

        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        if tab.is_read_only_recovery {
            let msg =
                "No se puede formatear una copia de recuperación de solo lectura.".to_string();
            self.formatter_ui.last_error = Some(msg.clone());
            self.status_notice = Some(msg);
            cx.notify();
            return;
        }
        if let Some(rel) = tab.relative_path.as_ref()
            && self.is_path_blocked_by_explorer_mutation(rel)
        {
            self.status_notice =
                Some("Hay una mutación del explorador en curso sobre ese archivo.".into());
            cx.notify();
            return;
        }
        let Some(editor) = self.editors.get(&tab_id).cloned() else {
            return;
        };

        let file_name = tab
            .relative_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or(&tab.title);
        let Some(language) = FormatLanguage::from_filename(file_name) else {
            let msg = describe_format_error(&FormatError::UnsupportedLanguage);
            self.formatter_ui.last_error = Some(msg.clone());
            self.status_notice = Some(msg);
            if save_after {
                self.save_tab_direct(tab_id, close_after_save, cx);
            } else {
                cx.notify();
            }
            return;
        };

        let (revision, text, active_ime, read_only) = editor.read_with(cx, |ed, _| {
            (
                ed.model.revision(),
                Arc::<str>::from(ed.model.text()),
                ed.model.has_active_ime(),
                ed.model.is_read_only(),
            )
        });
        if read_only {
            self.status_notice = Some("Documento de solo lectura.".into());
            cx.notify();
            return;
        }
        if active_ime {
            self.status_notice =
                Some("Finaliza la composición IME activa antes de formatear.".into());
            cx.notify();
            return;
        }

        let workspace_id = self.backend.as_ref().map(|b| b.workspace_id());
        let job = match self.formatter_ui.begin_request(
            tab_id,
            self.workspace_epoch,
            workspace_id,
            tab.model_generation,
            revision,
            save_after,
            close_after_save,
        ) {
            Ok(j) => j,
            Err(err) => {
                let msg = describe_format_error(&err);
                self.formatter_ui.last_error = Some(msg.clone());
                self.status_notice = Some(msg);
                cx.notify();
                return;
            }
        };

        let label = provider_label(job.provider);
        self.status_notice = Some(format!("Formateando con {label}…"));
        cx.notify();

        let request = FormatRequest {
            version: job.version,
            language,
            text,
            workspace_root: self.workspace_root.clone(),
        };
        let provider = job.provider;
        let expected_ws_epoch = self.workspace_epoch;
        let task = cx.background_spawn(async move {
            let handle = service.submit(provider, request)?;
            handle.wait()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.formatter_ui.finish_job(&job, expected_ws_epoch) {
                    return;
                }
                let current_ws = view.backend.as_ref().map(|b| b.workspace_id());
                let current_tab = view.tabs.tab(job.tab_id).cloned();
                let current_ed = view.editors.get(&job.tab_id).cloned();
                let (Some(cur_tab), Some(cur_ed)) = (current_tab, current_ed) else {
                    view.formatter_ui.last_error = Some(describe_format_error(&FormatError::Stale));
                    view.status_notice = view.formatter_ui.last_error.clone();
                    cx.notify();
                    return;
                };
                if let Some(path) = cur_tab.relative_path.as_deref()
                    && view.is_path_blocked_by_explorer_mutation(path)
                {
                    view.status_notice =
                        Some("Hay una mutación del explorador en curso sobre ese archivo.".into());
                    cx.notify();
                    return;
                }

                let live_rev = cur_ed.read(cx).model.revision();
                let current_version = FormatVersion {
                    workspace: current_ws,
                    document: DocumentId(cur_tab.id.0),
                    generation: cur_tab.model_generation,
                    revision: live_rev,
                    request_id: job.version.request_id,
                };

                let mut fallback_to_original = false;
                match result {
                    Ok(fmt_res) => match fmt_res.into_edit(current_version) {
                        Ok(Some(edit)) => {
                            let apply_res = cur_ed.update(cx, |ed, cx| {
                                let res = ed.model.apply_format_edit(live_rev, edit);
                                if matches!(res, Ok(true)) {
                                    let rows = ed.viewport_lines();
                                    ed.model.ensure_cursor_visible(rows);
                                }
                                cx.notify();
                                res
                            });
                            match apply_res {
                                Ok(changed) => {
                                    let msg = if changed {
                                        format!("Formato aplicado ({label}).")
                                    } else {
                                        format!("Sin cambios de formato ({label}).")
                                    };
                                    view.formatter_ui.last_error = None;
                                    view.formatter_ui.last_status = Some(msg.clone());
                                    view.status_notice = Some(msg);
                                    if job.save_after {
                                        view.save_tab_direct(job.tab_id, job.close_after_save, cx);
                                    }
                                }
                                Err(err) => {
                                    fallback_to_original = true;
                                    let msg = describe_service_error(&err).to_string();
                                    view.formatter_ui.last_error = Some(msg.clone());
                                    view.status_notice = Some(msg);
                                }
                            }
                        }
                        Ok(None) => {
                            let msg = format!("Sin cambios de formato ({label}).");
                            view.formatter_ui.last_error = None;
                            view.formatter_ui.last_status = Some(msg.clone());
                            view.status_notice = Some(msg);
                            if job.save_after {
                                view.save_tab_direct(job.tab_id, job.close_after_save, cx);
                            }
                        }
                        Err(err) => {
                            fallback_to_original = true;
                            let msg = describe_format_error(&err);
                            view.formatter_ui.last_error = Some(msg.clone());
                            view.status_notice = Some(msg);
                        }
                    },
                    Err(FormatError::ApprovalRequired) => {
                        fallback_to_original = true;
                        let msg = describe_format_error(&FormatError::ApprovalRequired);
                        view.formatter_ui.last_error = Some(msg.clone());
                        view.status_notice = Some(msg);
                        view.open_formatter_approval_dialog(provider, cx);
                    }
                    Err(err) => {
                        fallback_to_original = true;
                        let msg = describe_format_error(&err);
                        view.formatter_ui.last_error = Some(msg.clone());
                        view.status_notice = Some(msg);
                    }
                }
                if fallback_to_original
                    && job.save_after
                    && current_version == job.version
                    && !cur_ed.read(cx).model.has_active_ime()
                {
                    view.save_tab_direct(job.tab_id, job.close_after_save, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_formatter_approval_dialog(
        &mut self,
        provider: FormatProviderId,
        cx: &mut Context<Self>,
    ) {
        let _ = self.formatter_ui.open_approval_modal(
            provider,
            self.workspace_epoch,
            self.workspace_root.clone(),
        );
        self.fmt_input_a
            .update(cx, |i, cx| i.set_text("", false, cx));
        self.fmt_input_b
            .update(cx, |i, cx| i.set_text("", false, cx));
        self.fmt_input_c
            .update(cx, |i, cx| i.set_text("", false, cx));
        let default_ver = if provider == FormatProviderId::Prettier {
            "3.6.2"
        } else {
            "2.6.9"
        };
        self.fmt_input_ver
            .update(cx, |i, cx| i.set_text(default_ver, false, cx));
        cx.notify();
    }

    fn inspect_formatter_approval(&mut self, cx: &mut Context<Self>) {
        let txt_a = self.fmt_input_a.read(cx).text().to_string();
        let txt_b = self.fmt_input_b.read(cx).text().to_string();
        let txt_c = self.fmt_input_c.read(cx).text().to_string();
        let txt_ver = self.fmt_input_ver.read(cx).text().to_string();
        if let Some(m) = self.formatter_ui.approval_modal.as_mut() {
            match m.provider {
                FormatProviderId::Prettier => m.node_path = txt_a,
                FormatProviderId::Biome => m.biome_path = txt_a,
            }
            m.cli_path = txt_b;
            m.package_path = txt_c;
            m.version_input = txt_ver;
        }
        let Some(service) = self.formatter.clone() else {
            if let Some(m) = self.formatter_ui.approval_modal.as_mut() {
                m.error = Some("No hay FormatterService inyectado.".into());
            }
            cx.notify();
            return;
        };
        let expected_ws_epoch = self.workspace_epoch;
        let Some((seq, installation, version, ws_root)) =
            self.formatter_ui.begin_inspect(expected_ws_epoch)
        else {
            cx.notify();
            return;
        };
        cx.notify();

        let task = cx.background_spawn(async move {
            service.inspect(installation, version, ws_root.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |view, cx| {
                let _ = view
                    .formatter_ui
                    .accept_inspect_result(seq, expected_ws_epoch, res);
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_formatter_approval(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.formatter.clone() else {
            return;
        };
        let expected_ws_epoch = self.workspace_epoch;
        let Some((seq, proposal, ws_root)) = self.formatter_ui.begin_approve(expected_ws_epoch)
        else {
            cx.notify();
            return;
        };
        cx.notify();

        let task =
            cx.background_spawn(async move { service.approve(&proposal, ws_root.as_deref()) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |view, cx| {
                if view
                    .formatter_ui
                    .finish_approve_result(seq, expected_ws_epoch, res)
                    && let Some(msg) = view.formatter_ui.last_status.clone()
                {
                    view.status_notice = Some(msg);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_formatter_status_pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let active_label = if let Some(pending) = &self.formatter_ui.pending {
            format!("Formateando ({})…", provider_label(pending.provider))
        } else {
            format!("Formato: {}", provider_label(self.formatter_ui.provider))
        };
        let busy = self.formatter_ui.is_formatting();
        div()
            .id("status-formatter-pill")
            .cursor_pointer()
            .text_color(if busy {
                t.accent_primary.to_gpui()
            } else if self.formatter_ui.last_error.is_some() {
                t.status_warning.to_gpui()
            } else {
                t.fg_secondary.to_gpui()
            })
            .hover(|s| s.text_color(t.fg_primary.to_gpui()))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    cx.stop_propagation();
                    let next = this.formatter_ui.toggle_provider();
                    this.status_notice =
                        Some(format!("Proveedor de formato: {}.", provider_label(next)));
                    cx.notify();
                }),
            )
            .child(SharedString::from(active_label))
            .into_any_element()
    }

    pub fn set_live_url_opener(&mut self, opener: Option<LiveUrlOpenerCallback>) {
        self.live_url_opener = opener;
    }

    pub fn toggle_live_server(&mut self, cx: &mut Context<Self>) {
        if self.live_server.is_running() {
            self.stop_live_server(cx);
        } else if !self.live_server.is_busy() {
            self.start_live_server(cx);
        }
    }

    pub fn start_live_server(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            let msg = "Abre un workspace antes de iniciar Live Server.".to_string();
            self.live_server.status = LiveServerStatus::Error(msg.clone());
            self.status_notice = Some(msg);
            cx.notify();
            return;
        };
        if backend.live_preview_backend().is_none() {
            let msg = "Este workspace no expone servidor Live Server.".to_string();
            self.live_server.status = LiveServerStatus::Error(msg.clone());
            self.status_notice = Some(msg);
            cx.notify();
            return;
        };
        let expected_ws = (backend.workspace_id(), self.workspace_epoch);
        let Some((seq, port)) = self.live_server.begin_start() else {
            return;
        };
        self.status_notice = Some("Iniciando Live Server local…".into());
        cx.notify();

        let task = cx.background_spawn(async move {
            match backend.live_preview_backend() {
                Some(bridge) => bridge.start_live_preview(port),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "puente Live Server no disponible",
                )),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let stale_handle = this
                .update(cx, |view, cx| {
                    let current = view.current_workspace_token();
                    let stale =
                        match view
                            .live_server
                            .finish_start(seq, expected_ws, current, result)
                        {
                            FinishStartOutcome::Started { port, auto_reload } => {
                                view.status_notice = Some(if auto_reload {
                                    format!(
                                        "Live Server activo en puerto :{port} (recarga automática)."
                                    )
                                } else {
                                    format!("Live Server activo en puerto :{port}.")
                                });
                                None
                            }
                            FinishStartOutcome::Failed(msg) => {
                                view.status_notice = Some(msg);
                                None
                            }
                            FinishStartOutcome::IgnoredStale { stale_handle } => stale_handle,
                        };
                    cx.notify();
                    stale
                })
                .ok()
                .flatten();
            if let Some(handle) = stale_handle {
                let _ = cx
                    .background_executor()
                    .spawn(async move {
                        let _ = handle.stop();
                    })
                    .await;
            }
        })
        .detach();
    }

    pub fn stop_live_server(&mut self, cx: &mut Context<Self>) {
        let Some((seq, port, handle)) = self.live_server.begin_stop() else {
            if !self.live_server.is_busy() {
                self.live_server.status = LiveServerStatus::Stopped;
                self.status_notice = Some("Live Server detenido.".into());
                cx.notify();
            }
            return;
        };
        self.status_notice = Some(format!("Deteniendo Live Server (:{port})…"));
        cx.notify();

        let task = cx.background_spawn(async move { handle.stop() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                match view.live_server.finish_stop(seq, port, result) {
                    FinishStopOutcome::Stopped(_) => {
                        view.status_notice = Some(format!("Live Server detenido (:{port})."));
                    }
                    FinishStopOutcome::Failed(msg) => {
                        view.status_notice = Some(msg);
                    }
                    FinishStopOutcome::IgnoredStale => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_live_server_in_browser(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.live_server.session_url().map(str::to_string) else {
            self.status_notice = Some("Inicia Go Live antes de abrir el navegador.".into());
            cx.notify();
            return;
        };
        if let Some(opener) = &self.live_url_opener {
            opener(&url);
        } else {
            cx.open_url(&url);
        }
        if let Some(port) = self.live_server.active_port() {
            self.status_notice = Some(format!("Vista previa abierta en puerto :{port}."));
        }
        cx.notify();
    }

    fn cancel_live_server_on_switch(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.live_server.cancel_for_workspace_switch() {
            cx.background_spawn(async move {
                let _ = handle.stop();
            })
            .detach();
        }
    }

    fn render_live_server_status_pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let running = self.live_server.is_running();
        let busy = self.live_server.is_busy();
        let is_err = matches!(self.live_server.status, LiveServerStatus::Error(_));
        let label = self.live_server.pill_label();

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id("status-live-server-pill")
                    .cursor_pointer()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(3.))
                    .bg(if running {
                        t.accent_primary.to_gpui()
                    } else {
                        t.bg_subtle.to_gpui()
                    })
                    .text_color(if running {
                        t.fg_inverse.to_gpui()
                    } else if is_err {
                        t.status_danger.to_gpui()
                    } else if busy {
                        t.accent_primary.to_gpui()
                    } else {
                        t.fg_secondary.to_gpui()
                    })
                    .hover(|s| s.text_color(t.fg_primary.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            cx.stop_propagation();
                            this.toggle_live_server(cx);
                        }),
                    )
                    .child(SharedString::from(label)),
            )
            .when(running, |row| {
                row.child(
                    div()
                        .id("status-live-open-pill")
                        .cursor_pointer()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(t.border_subtle.to_gpui())
                        .text_color(t.fg_primary.to_gpui())
                        .hover(|s| s.bg(t.bg_hover.to_gpui()))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_live_server_in_browser(cx);
                            }),
                        )
                        .child("Abrir"),
                )
            })
            .into_any_element()
    }

    fn render_formatter_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let provider = self.formatter_ui.provider;
        let busy = self.formatter_ui.is_formatting();
        div()
            .mt(px(8.))
            .p(px(8.))
            .rounded(px(4.))
            .bg(t.bg_canvas.to_gpui())
            .border_1()
            .border_color(t.border_subtle.to_gpui())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.fg_muted.to_gpui())
                    .child("Formateador (Shift+Alt+F)"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .child(self.render_small_button(
                        "fmt-provider-prettier",
                        "Prettier",
                        provider == FormatProviderId::Prettier,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.formatter_ui.set_provider(FormatProviderId::Prettier);
                            cx.notify();
                        }),
                    ))
                    .child(self.render_small_button(
                        "fmt-provider-biome",
                        "Biome",
                        provider == FormatProviderId::Biome,
                        false,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.formatter_ui.set_provider(FormatProviderId::Biome);
                            cx.notify();
                        }),
                    )),
            )
            .child(self.render_small_button(
                "fmt-on-save-toggle",
                if self.formatter_ui.format_on_save {
                    "Format on Save: Activado"
                } else {
                    "Format on Save: Desactivado"
                },
                self.formatter_ui.format_on_save,
                false,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.formatter_ui.format_on_save = !this.formatter_ui.format_on_save;
                    cx.notify();
                }),
            ))
            .child(self.render_small_button(
                "fmt-run-now",
                if busy {
                    "Formateando…"
                } else {
                    "Formatear archivo activo"
                },
                false,
                false,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if let Some(id) = this.tabs.active {
                        this.request_format_tab(id, false, false, cx);
                    }
                }),
            ))
            .child(self.render_small_button(
                "fmt-open-approval",
                "Inspeccionar / Aprobar proveedor…",
                false,
                false,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    this.open_formatter_approval_dialog(provider, cx);
                }),
            ))
            .when_some(self.formatter_ui.last_error.clone(), |col, err| {
                col.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.status_danger.to_gpui())
                        .child(err),
                )
            })
            .when_some(self.formatter_ui.last_status.clone(), |col, msg| {
                col.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.fg_secondary.to_gpui())
                        .child(msg),
                )
            })
            .into_any_element()
    }

    fn render_formatter_approval_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.formatter_ui.approval_modal.clone()?;
        let t = &self.theme.tokens;
        let busy = matches!(
            modal.stage,
            FormatterApprovalStage::Inspecting | FormatterApprovalStage::Approving
        );
        let proposal = match &modal.stage {
            FormatterApprovalStage::Proposal(p) => Some(p.clone()),
            _ => None,
        };
        let label = provider_label(modal.provider);

        Some(
            div()
                .id("formatter-approval-backdrop")
                .absolute()
                .inset_0()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(520.))
                        .p(px(16.))
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(t.fg_primary.to_gpui())
                                .child(format!("Inspección y aprobación de {label}")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(6.))
                                .child(self.render_small_button(
                                    "modal-fmt-prettier",
                                    "Prettier",
                                    modal.provider == FormatProviderId::Prettier,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                        if let Some(m) = this.formatter_ui.approval_modal.as_mut() {
                                            m.provider = FormatProviderId::Prettier;
                                            m.stage = FormatterApprovalStage::Configure;
                                            m.error = None;
                                        }
                                        cx.notify();
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "modal-fmt-biome",
                                    "Biome",
                                    modal.provider == FormatProviderId::Biome,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                        if let Some(m) = this.formatter_ui.approval_modal.as_mut() {
                                            m.provider = FormatProviderId::Biome;
                                            m.stage = FormatterApprovalStage::Configure;
                                            m.error = None;
                                        }
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(self.fmt_input_a.clone())
                        .when(modal.provider == FormatProviderId::Prettier, |col| {
                            col.child(self.fmt_input_b.clone())
                                .child(self.fmt_input_c.clone())
                        })
                        .child(self.fmt_input_ver.clone())
                        .when_some(proposal, |col, p| {
                            let hex = format_sha256_hex(&p.sha256);
                            col.child(
                                div()
                                    .p(px(8.))
                                    .rounded(px(4.))
                                    .bg(t.bg_canvas.to_gpui())
                                    .border_1()
                                    .border_color(t.accent_primary.to_gpui())
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .text_size(px(11.))
                                    .child(format!("Versión verificada: {}", p.version))
                                    .child(format!("Instalación: {:?}", p.installation))
                                    .child(format!("SHA-256: {hex}")),
                            )
                        })
                        .when_some(modal.error.clone(), |col, err| {
                            col.child(
                                div()
                                    .p(px(8.))
                                    .rounded(px(4.))
                                    .bg(t.bg_canvas.to_gpui())
                                    .border_1()
                                    .border_color(t.status_danger.to_gpui())
                                    .text_size(px(11.))
                                    .text_color(t.status_danger.to_gpui())
                                    .child(err),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(self.render_small_button(
                                    "fmt-modal-cancel",
                                    "Cancelar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                        if let Some(m) = &this.formatter_ui.approval_modal
                                            && !matches!(
                                                m.stage,
                                                FormatterApprovalStage::Inspecting
                                                    | FormatterApprovalStage::Approving
                                            )
                                        {
                                            this.formatter_ui.approval_modal = None;
                                            cx.notify();
                                        }
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "fmt-modal-inspect",
                                    if matches!(modal.stage, FormatterApprovalStage::Inspecting) {
                                        "Inspeccionando…"
                                    } else {
                                        "Inspeccionar"
                                    },
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        if !busy {
                                            this.inspect_formatter_approval(cx);
                                        }
                                    }),
                                ))
                                .when(
                                    matches!(modal.stage, FormatterApprovalStage::Proposal(_)),
                                    |row| {
                                        row.child(self.render_small_button(
                                            "fmt-modal-approve",
                                            "Confirmar y aprobar",
                                            true,
                                            false,
                                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                                this.confirm_formatter_approval(cx);
                                            }),
                                        ))
                                    },
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_explorer_dialog_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dlg = self.explorer_dialog.clone()?;
        let t = &self.theme.tokens;
        let is_remove = matches!(dlg.kind, ExplorerDialogKind::ConfirmRemove { .. });

        let (title, subtitle, confirm_label) = match &dlg.kind {
            ExplorerDialogKind::CreateFile { parent, .. } => (
                "Nuevo archivo",
                format!(
                    "Carpeta destino: {}",
                    if parent.as_os_str().is_empty() {
                        "/".into()
                    } else {
                        normalize_rel_display(parent)
                    }
                ),
                "Crear archivo",
            ),
            ExplorerDialogKind::CreateFolder { parent, .. } => (
                "Nueva carpeta",
                format!(
                    "Carpeta destino: {} (admite rutas anidadas ej. assets/images)",
                    if parent.as_os_str().is_empty() {
                        "/".into()
                    } else {
                        normalize_rel_display(parent)
                    }
                ),
                "Crear carpeta",
            ),
            ExplorerDialogKind::Rename { target } => (
                "Renombrar entrada",
                format!("Elemento actual: {}", normalize_rel_display(&target.path)),
                "Renombrar",
            ),
            ExplorerDialogKind::ConfirmRemove {
                target,
                affected_tabs,
            } => {
                let scope = if target.kind == ExplorerEntryKind::Directory {
                    "la carpeta y todo su subárbol"
                } else {
                    "el archivo"
                };
                let tabs_note = if *affected_tabs > 0 {
                    format!(" Se cerrarán {affected_tabs} pestaña(s) abierta(s).")
                } else {
                    String::new()
                };
                (
                    "Confirmar eliminación recuperable",
                    format!(
                        "Se moverá {scope} '{}' a recuperación local (.nexo-save-removed-*); no se borra permanentemente.{tabs_note}",
                        normalize_rel_display(&target.path)
                    ),
                    "Mover a recuperación",
                )
            }
        };

        Some(
            div()
                .id("explorer-dialog-scrim")
                .key_context("NexoExplorerDialog")
                .track_focus(&self.explorer_dialog_focus)
                .on_key_down(cx.listener(Self::on_explorer_dialog_key_down))
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        this.focus_active_zone(w, cx);
                    }),
                )
                .child(
                    div()
                        .w(px(460.))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, w, cx| {
                                cx.stop_propagation();
                                this.focus_active_zone(w, cx);
                            }),
                        )
                        .p(px(16.))
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(t.fg_primary.to_gpui())
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child(subtitle),
                        )
                        .when(!is_remove, |card| card.child(self.explorer_input.clone()))
                        .when_some(dlg.error.clone(), |card, err| {
                            card.child(
                                div()
                                    .p(px(8.))
                                    .rounded(px(4.))
                                    .bg(t.bg_canvas.to_gpui())
                                    .border_1()
                                    .border_color(t.status_danger.to_gpui())
                                    .text_size(px(11.))
                                    .text_color(t.status_danger.to_gpui())
                                    .child(err),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(self.render_small_button(
                                    "explorer-dlg-cancel",
                                    "Cancelar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                        if let Some(d) = &this.explorer_dialog
                                            && d.busy
                                        {
                                            return;
                                        }
                                        this.explorer_dialog = None;
                                        this.focus_active_zone(w, cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "explorer-dlg-confirm",
                                    if dlg.busy {
                                        "Procesando…"
                                    } else {
                                        confirm_label
                                    },
                                    !is_remove,
                                    is_remove,
                                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                        this.confirm_explorer_dialog(w, cx);
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_splitter(&self, target: SplitterTarget, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let is_dragging = self.dragging.is_some_and(|d| d.target == target);
        let color = if is_dragging {
            t.accent_primary.to_gpui()
        } else {
            t.border_subtle.to_gpui()
        };

        match target {
            SplitterTarget::PrimarySidebar | SplitterTarget::SecondarySidebar => div()
                .id(match target {
                    SplitterTarget::PrimarySidebar => "splitter-primary",
                    _ => "splitter-secondary",
                })
                .w(px(SPLITTER_HIT_PX))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .bg(t.bg_canvas.to_gpui())
                .hover(|s| s.bg(t.accent_primary.to_gpui()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.on_splitter_down(target, ev, cx);
                    }),
                )
                .child(div().w(px(1.)).h_full().bg(color))
                .into_any_element(),
            SplitterTarget::BottomPanel => div()
                .id("splitter-bottom")
                .h(px(SPLITTER_HIT_PX))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_row_resize()
                .bg(t.bg_canvas.to_gpui())
                .hover(|s| s.bg(t.accent_primary.to_gpui()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.on_splitter_down(target, ev, cx);
                    }),
                )
                .child(div().h(px(1.)).w_full().bg(color))
                .into_any_element(),
        }
    }
}

impl Focusable for NexoShellView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.handles.root.clone()
    }
}

impl Render for NexoShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;

        let mut center_col = div()
            .flex_1()
            .h_full()
            .min_w(px(MIN_EDITOR_WIDTH))
            .flex()
            .flex_col();
        if !self.state.bottom_maximized {
            center_col = center_col.child(self.render_editor_area(cx));
        }
        if self.state.effective_bottom_open() {
            if !self.state.bottom_maximized {
                center_col =
                    center_col.child(self.render_splitter(SplitterTarget::BottomPanel, cx));
            }
            center_col = center_col.child(self.render_bottom_panel(cx));
        }

        let mut body_row = div()
            .flex_1()
            .w_full()
            .min_h(px(160.))
            .flex()
            .flex_row()
            .child(self.render_activity_rail(cx));

        if self.state.effective_primary_open() {
            body_row = body_row
                .child(self.render_primary_sidebar(cx))
                .child(self.render_splitter(SplitterTarget::PrimarySidebar, cx));
        }

        body_row = body_row.child(center_col);

        if self.state.effective_secondary_open() {
            body_row = body_row
                .child(self.render_splitter(SplitterTarget::SecondarySidebar, cx))
                .child(self.render_secondary_sidebar(cx));
        }

        div()
            .id("nexo-shell-root")
            .key_context("NexoShell")
            .track_focus(&self.handles.root)
            .relative()
            .on_action(cx.listener(Self::on_toggle_primary))
            .on_action(cx.listener(Self::on_toggle_bottom))
            .on_action(cx.listener(Self::on_toggle_secondary))
            .on_action(cx.listener(Self::on_resize_primary_grow))
            .on_action(cx.listener(Self::on_resize_primary_shrink))
            .on_action(cx.listener(Self::on_resize_bottom_grow))
            .on_action(cx.listener(Self::on_resize_bottom_shrink))
            .on_action(cx.listener(Self::on_reset_splitters))
            .on_action(cx.listener(Self::on_toggle_live_server))
            .on_action(cx.listener(Self::on_open_live_server_browser))
            .on_action(cx.listener(Self::on_focus_next_zone))
            .on_action(cx.listener(Self::on_focus_prev_zone))
            .on_action(cx.listener(Self::on_tab_next))
            .on_action(cx.listener(Self::on_tab_prev))
            .on_action(cx.listener(Self::on_cycle_theme))
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(Self::on_open_quick_open))
            .on_action(cx.listener(Self::on_open_command_palette))
            .on_action(cx.listener(Self::on_open_global_search))
            .on_action(cx.listener(Self::on_open_local_find))
            .on_action(cx.listener(Self::on_open_local_replace))
            .on_action(cx.listener(Self::on_find_next_match))
            .on_action(cx.listener(Self::on_find_prev_match))
            .on_action(cx.listener(Self::on_reload_active))
            .on_action(cx.listener(Self::on_save_active))
            .on_action(cx.listener(Self::on_format_document))
            .on_action(cx.listener(Self::on_close_active_tab))
            .on_action(cx.listener(Self::on_next_doc_tab))
            .on_action(cx.listener(Self::on_prev_doc_tab))
            .on_action(cx.listener(Self::on_escape_overlay))
            .on_action(cx.listener(Self::on_quit_requested))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg_canvas.to_gpui())
            .text_color(t.fg_primary.to_gpui())
            .child(self.render_title_bar(cx))
            .child(body_row)
            .child(self.render_status_bar(window, cx))
            .children(self.render_context_menu(cx))
            .children(self.render_palette_modal(cx))
            .children(self.render_explorer_dialog_modal(cx))
            .children(self.render_formatter_approval_modal(cx))
            .children(self.render_switch_prompt_modal(cx))
            .children(self.render_exit_prompt_modal(cx))
            .children(self.render_close_prompt_modal(cx))
    }
}

/// Captures a workspace-scoped state snapshot without leaking recovery tabs into persisted sessions.
pub fn build_persisted_state(
    workspace_id: WorkspaceId,
    theme_id: ThemeId,
    tabs: &TabManager,
) -> ShellPersistedState {
    let mut persisted_paths = Vec::new();
    let mut active_tab = None;
    for tab in &tabs.tabs {
        if tab.is_read_only_recovery {
            continue;
        }
        let Some(rel) = tab.relative_path.as_ref() else {
            continue;
        };
        if path_is_inside_recovery(rel) {
            continue;
        }
        if tabs.active == Some(tab.id) {
            active_tab = Some(persisted_paths.len());
        }
        persisted_paths.push(rel.clone());
    }
    ShellPersistedState {
        workspace_id,
        preferences: ShellPreferences {
            theme: Some(theme_id.slug().to_string()),
        },
        session: ShellSessionSnapshot {
            tabs: persisted_paths,
            active_tab,
        },
    }
}

fn collect_unsaved_for_switch(
    tabs: &TabManager,
    is_dirty: impl Fn(TabId) -> bool,
) -> (Vec<String>, Vec<TabId>, Vec<TabId>) {
    let mut dirty_titles = Vec::new();
    let mut dirty_ids = Vec::new();
    let mut saving_ids = Vec::new();
    for tab in &tabs.tabs {
        let dirty = is_dirty(tab.id);
        let saving = tab.is_saving || tab.active_save_seq.is_some();
        if dirty || saving {
            dirty_titles.push(tab.title.clone());
        }
        if dirty {
            dirty_ids.push(tab.id);
        }
        if saving {
            saving_ids.push(tab.id);
        }
    }
    (dirty_titles, dirty_ids, saving_ids)
}

fn bind_shell_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", TogglePrimarySidebar, None),
        KeyBinding::new("ctrl-j", ToggleBottomPanel, None),
        KeyBinding::new("ctrl-alt-b", ToggleSecondarySidebar, None),
        KeyBinding::new("ctrl-alt-right", ResizePrimaryGrow, None),
        KeyBinding::new("ctrl-alt-left", ResizePrimaryShrink, None),
        KeyBinding::new("ctrl-alt-up", ResizeBottomGrow, None),
        KeyBinding::new("ctrl-alt-down", ResizeBottomShrink, None),
        KeyBinding::new("ctrl-alt-0", ResetSplitters, None),
        KeyBinding::new("ctrl-alt-l", ToggleLiveServer, None),
        KeyBinding::new("f6", FocusNextZone, None),
        KeyBinding::new("shift-f6", FocusPrevZone, None),
        KeyBinding::new("tab", TabNext, None),
        KeyBinding::new("shift-tab", TabPrev, None),
        KeyBinding::new("ctrl-shift-t", CycleTheme, None),
        KeyBinding::new("ctrl-o", OpenFolder, None),
        KeyBinding::new("ctrl-p", OpenQuickOpen, None),
        KeyBinding::new("ctrl-shift-p", OpenCommandPalette, None),
        KeyBinding::new("f1", OpenCommandPalette, None),
        KeyBinding::new("ctrl-shift-f", OpenGlobalSearch, None),
        KeyBinding::new("ctrl-f", OpenLocalFind, None),
        KeyBinding::new("ctrl-h", OpenLocalReplace, None),
        KeyBinding::new("f3", FindNextMatch, None),
        KeyBinding::new("shift-f3", FindPrevMatch, None),
        KeyBinding::new("ctrl-s", SaveActiveFile, None),
        KeyBinding::new("shift-alt-f", FormatDocument, None),
        KeyBinding::new("ctrl-w", CloseActiveTab, None),
        KeyBinding::new("ctrl-tab", NextDocumentTab, None),
        KeyBinding::new("ctrl-shift-tab", PrevDocumentTab, None),
        KeyBinding::new("escape", EscapeOverlay, None),
        KeyBinding::new("up", TreeUp, Some("NexoExplorer")),
        KeyBinding::new("down", TreeDown, Some("NexoExplorer")),
        KeyBinding::new("left", TreeLeft, Some("NexoExplorer")),
        KeyBinding::new("right", TreeRight, Some("NexoExplorer")),
        KeyBinding::new("home", TreeHome, Some("NexoExplorer")),
        KeyBinding::new("end", TreeEnd, Some("NexoExplorer")),
        KeyBinding::new("enter", TreeOpen, Some("NexoExplorer")),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    bind_editor_keys(cx);
    bind_text_input_keys(cx);
}

/// Public production entrypoint injecting an optional real backend, initial session, folder-open
/// factory, and off-thread persistence sink.
pub fn run_shell_with_config(config: ShellLaunchConfig) {
    init_logger(config.options.log_file.clone());
    log::info!(target: "nexo_shell", "starting nexo_shell");

    Application::new()
        .with_assets(NexoAssets)
        .run(move |cx: &mut App| {
            bind_shell_keys(cx);

            let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
            let launch_cfg = config.clone();
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |window, cx| cx.new(move |cx| NexoShellView::new_with_config(launch_cfg, window, cx)),
                )
                .expect("open Nexo Shell window");

            let _ = window.update(cx, |root, window, cx| {
                let scale = window.scale_factor();
                let vp = window.viewport_size();
                log::info!(
                    target: "nexo_shell",
                    "shell_window_opened scale={:.2} viewport={}x{} theme={}",
                    scale,
                    f32::from(vp.width),
                    f32::from(vp.height),
                    root.theme.id
                );

                cx.observe_window_bounds(window, |view, window, cx| {
                    let vp = window.viewport_size();
                    let w = f32::from(vp.width);
                    let h = f32::from(vp.height);
                    view.resize_events += 1;
                    view.state.apply_viewport(w, h);
                    log::info!(
                        target: "nexo_shell",
                        "shell_bounds_changed count={} viewport={:.0}x{:.0} primary_open={} secondary_open={}",
                        view.resize_events,
                        w,
                        h,
                        view.state.effective_primary_open(),
                        view.state.effective_secondary_open()
                    );
                    cx.notify();
                })
                .detach();

                cx.activate(true);
            });
        });
}

pub fn run_shell(options: ShellOptions) {
    if options.auto_verify_secs.is_none() {
        run_shell_with_config(ShellLaunchConfig::demo(options));
        return;
    }

    init_logger(options.log_file.clone());
    log::info!(target: "nexo_shell", "starting nexo_shell");

    Application::new()
        .with_assets(NexoAssets)
        .run(move |cx: &mut App| {
            bind_shell_keys(cx);

            let mem_backend = InMemoryWorkspaceBackend::demo_workspace();
            let backend: Arc<dyn WorkspaceBackend> = mem_backend.clone();
            let mut demo_cfg = ShellLaunchConfig::demo(options.clone());
            demo_cfg.initial_backend = Some(backend);

            let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |window, cx| cx.new(move |cx| NexoShellView::new_with_config(demo_cfg, window, cx)),
                )
                .expect("open Nexo Shell window");

            let auto_secs = options.auto_verify_secs;
            let _ = window.update(cx, |root, window, cx| {
                let scale = window.scale_factor();
                let vp = window.viewport_size();
                log::info!(
                    target: "nexo_shell",
                    "shell_window_opened scale={:.2} viewport={}x{} theme={}",
                    scale,
                    f32::from(vp.width),
                    f32::from(vp.height),
                    root.theme.id
                );

                cx.observe_window_bounds(window, |view, window, cx| {
                    let vp = window.viewport_size();
                    let w = f32::from(vp.width);
                    let h = f32::from(vp.height);
                    view.resize_events += 1;
                    view.state.apply_viewport(w, h);
                    log::info!(
                        target: "nexo_shell",
                        "shell_bounds_changed count={} viewport={:.0}x{:.0} primary_open={} secondary_open={}",
                        view.resize_events,
                        w,
                        h,
                        view.state.effective_primary_open(),
                        view.state.effective_secondary_open()
                    );
                    cx.notify();
                })
                .detach();

                cx.activate(true);
            });

            if let Some(secs) = auto_secs {
                let verify_win = window;
                let verify_backend = mem_backend.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let _ = verify_win.update(cx, |root, window, cx| {
                        let z1 = root.state.cycle_focus(true);
                        root.focus_active_zone(window, cx);
                        root.cycle_theme(cx);
                        root.state.resize_splitter(SplitterTarget::PrimarySidebar, 300.0);
                        root.state.resize_splitter(SplitterTarget::BottomPanel, 250.0);
                        root.state.resize_splitter(SplitterTarget::SecondarySidebar, 360.0);
                        root.state.focus_zone = FocusZone::EditorArea;
                        root.open_workspace_file(PathBuf::from("src/editor.rs"), false, true, cx);
                        root.focus_active_zone(window, cx);
                        if let Some(ed) = root.active_editor().cloned() {
                            ed.update(cx, |ed, cx| {
                                let _ = ed.model.replace_text_utf16(None, "// 🚀 ñ áéíóú ");
                                let _ = ed.model.replace_and_mark_text_utf16(None, "nihongo", None);
                                let _ = ed.model.replace_text_utf16(None, "日本語");
                                ed.model.move_left(true);
                                let _ = ed.model.undo();
                                let _ = ed.model.redo();
                                cx.notify();
                            });
                        }
                        // Trigger dirty close modal then cancel cleanly
                        if let Some(active_id) = root.tabs.active {
                            root.request_close_tab(active_id, cx);
                        }
                        let modal_opened = root.tabs.close_prompt.is_some();
                        root.tabs.cancel_close_prompt();
                        // Trigger external modification conflict on save preserving modified buffer
                        if let Some(active_id) = root.tabs.active
                            && let Some(rel) = root.tabs.tab(active_id).and_then(|t| t.relative_path.clone())
                        {
                            verify_backend.simulate_external_modification(&rel, "// Modificado externamente\n");
                            root.save_tab(active_id, false, cx);
                        }
                        root.open_workspace_file(
                            PathBuf::from("src/.nexo-save-1042-0/previous"),
                            true,
                            false,
                            cx,
                        );
                        log::info!(
                            target: "nexo_shell",
                            "auto_verify_exercise focus={:?} theme={} rows={} recoveries={} modal_opened={}",
                            z1,
                            root.theme.id,
                            root.explorer.visible_rows.len(),
                            root.explorer.recovery_items.len(),
                            modal_opened
                        );
                        window.resize(size(px(900.0), px(680.0)));
                    });

                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    let _ = verify_win.update(cx, |root, window, cx| {
                        let mut recovery_readonly_ok = false;
                        if let Some(rec_id) = root
                            .tabs
                            .find_by_path(Path::new("src/.nexo-save-1042-0/previous"))
                            && let Some(rec_ed) = root.editors.get(&rec_id).cloned()
                        {
                            rec_ed.update(cx, |ed, _| {
                                let before = ed.model.text().to_string();
                                let ro = ed.model.is_read_only();
                                let block_insert = ed.model.insert_text("hack").is_err();
                                let block_ime =
                                    ed.model.replace_and_mark_text_utf16(None, "x", None).is_err();
                                ed.model.select_all();
                                let can_copy = ed.model.selected_text().is_some();
                                recovery_readonly_ok = ro
                                    && block_insert
                                    && block_ime
                                    && can_copy
                                    && ed.model.text() == before;
                            });
                        }
                        if let Some(readme_id) = root.tabs.find_by_path(Path::new("README.md")) {
                            root.tabs.activate(readme_id);
                            root.state.focus_zone = FocusZone::EditorArea;
                            root.focus_active_zone(window, cx);
                        }
                        let dirty_preserved = root
                            .active_editor()
                            .is_some_and(|ed| ed.read(cx).model.is_dirty());
                        let conflict_detected = root.tabs.active_tab().is_some_and(|t| {
                            matches!(t.sync_state, DocumentSyncState::ExternalConflict { .. })
                        });
                        log::info!(
                            target: "nexo_shell",
                            "auto_verify_a012 tabs={} dirty_preserved={} conflict_detected={} recovery_readonly_ok={} recoveries={}",
                            root.tabs.tabs.len(),
                            dirty_preserved,
                            conflict_detected,
                            recovery_readonly_ok,
                            root.explorer.recovery_items.len()
                        );
                        root.open_palette(PaletteMode::QuickOpen, window, cx);
                        root.palette.push_str("editor");
                        let qo_hits = root.current_palette_entries().len();
                        root.open_palette(PaletteMode::CommandPalette, window, cx);
                        root.palette.push_str("carpeta");
                        let cmd_hits = root.current_palette_entries().len();
                        root.palette.close();
                        root.focus_active_zone(window, cx);
                        log::info!(
                            target: "nexo_shell",
                            "auto_verify_a013 workspace_id={} quick_open_hits={} cmd_hits={}",
                            root.backend.as_ref().map(|b| b.workspace_id().0).unwrap_or(0),
                            qo_hits,
                            cmd_hits
                        );
                        cx.notify();
                    });

                    let wait_ms = secs.saturating_mul(1000).saturating_sub(700).max(500);
                    cx.background_executor()
                        .timer(Duration::from_millis(wait_ms))
                        .await;
                    log::info!(target: "nexo_shell", "auto_verify_complete_quitting");
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::EditorModel;

    #[test]
    fn gpui_live_server_go_live_port_reload_open_browser_conflict_and_switch() {
        use crate::explorer::{SaveFailure, SaveOutcome, WorkspaceEntry};
        use crate::live_server_ui::{LivePreviewBackend, LivePreviewHandle};
        use gpui::Keystroke;
        use nexo_contracts::ServiceError;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct FakeLiveHandle {
            port: u16,
            url: String,
            running: Arc<AtomicBool>,
            stopped_count: Arc<AtomicUsize>,
        }

        impl LivePreviewHandle for FakeLiveHandle {
            fn port(&self) -> u16 {
                self.port
            }
            fn url(&self) -> &str {
                &self.url
            }
            fn running(&self) -> bool {
                self.running.load(Ordering::Acquire)
            }
            fn cancel(&self) {
                self.running.store(false, Ordering::Release);
            }
            fn stop(self: Box<Self>) -> std::io::Result<()> {
                self.running.store(false, Ordering::Release);
                self.stopped_count.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
        }

        struct FakeLiveBackend {
            id: WorkspaceId,
            port_to_bind: u16,
            conflict_mode: Arc<AtomicBool>,
            stopped_count: Arc<AtomicUsize>,
        }

        impl LivePreviewBackend for FakeLiveBackend {
            fn start_live_preview(
                &self,
                _port: u16,
            ) -> std::io::Result<(WorkspaceId, Box<dyn LivePreviewHandle>)> {
                if self.conflict_mode.load(Ordering::Acquire) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AddrInUse,
                        "port occupied",
                    ));
                }
                let url = format!("http://127.0.0.1:{}/0123456789abcdef/", self.port_to_bind);
                Ok((
                    self.id,
                    Box::new(FakeLiveHandle {
                        port: self.port_to_bind,
                        url,
                        running: Arc::new(AtomicBool::new(true)),
                        stopped_count: Arc::clone(&self.stopped_count),
                    }),
                ))
            }
        }

        impl WorkspaceBackend for FakeLiveBackend {
            fn workspace_id(&self) -> WorkspaceId {
                self.id
            }
            fn workspace_name(&self) -> &str {
                "live-ws"
            }
            fn entries(&self, _: &Path) -> Result<Vec<WorkspaceEntry>, ServiceError> {
                Ok(Vec::new())
            }
            fn read(&self, _: &Path) -> Result<OpenedWorkspaceFile, ServiceError> {
                Err(ServiceError::NotFound)
            }
            fn save(&self, _: &Path, _: &str, _: String) -> Result<SaveOutcome, SaveFailure> {
                Err(SaveFailure {
                    cause: ServiceError::NotFound,
                    recovery: None,
                })
            }
            fn live_preview_backend(&self) -> Option<&dyn LivePreviewBackend> {
                Some(self)
            }
        }

        #[derive(Debug, PartialEq)]
        struct A034Summary {
            started_with_port_and_auto: bool,
            opened_explicit_url: bool,
            stopped_explicitly: bool,
            conflict_handled: bool,
            stopped_on_workspace_switch: bool,
        }

        let summary_slot: Arc<Mutex<Option<A034Summary>>> = Arc::new(Mutex::new(None));
        let summary_capture = Arc::clone(&summary_slot);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let conflict_mode = Arc::new(AtomicBool::new(false));
                let stopped_count = Arc::new(AtomicUsize::new(0));
                let backend = Arc::new(FakeLiveBackend {
                    id: WorkspaceId(101),
                    port_to_bind: 5512,
                    conflict_mode: Arc::clone(&conflict_mode),
                    stopped_count: Arc::clone(&stopped_count),
                });
                let next_backend = Arc::new(FakeLiveBackend {
                    id: WorkspaceId(202),
                    port_to_bind: 5513,
                    conflict_mode: Arc::new(AtomicBool::new(false)),
                    stopped_count: Arc::new(AtomicUsize::new(0)),
                });

                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.initial_backend = Some(backend);
                cfg.on_persist_state = Some(Arc::new(|_| Ok(())));

                let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);
                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |window, cx| {
                            let e = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(e.clone());
                            e
                        },
                    )
                    .expect("open offscreen A-034 window");
                let view = view_slot.lock().unwrap().take().unwrap();
                let opened_urls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
                let opened_capture = Arc::clone(&opened_urls);
                let _ = window.update(cx, |shell, _, _| {
                    shell.set_live_url_opener(Some(Arc::new(move |u| {
                        opened_capture.lock().unwrap().push(u.to_string());
                    })));
                });

                let any_window: gpui::AnyWindowHandle = window.into();
                cx.spawn(async move |cx| {
                    let _ = cx.update_window(any_window, |_, w, cx| {
                        w.focus(&view.read(cx).handles.root);
                        let _ = w.draw(cx);
                        let _ = w.dispatch_keystroke(Keystroke::parse("ctrl-alt-l").unwrap(), cx);
                    });
                    for _ in 0..40 {
                        if cx
                            .update(|cx| view.read(cx).live_server.is_running())
                            .unwrap_or(false)
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                    }
                    let started_with_port_and_auto = cx
                        .update(|cx| {
                            let s = &view.read(cx).live_server;
                            s.is_running()
                                && s.active_port() == Some(5512)
                                && s.pill_label() == "Live :5512 · Auto"
                        })
                        .unwrap_or(false);

                    let _ = window.update(cx, |shell, _, cx| {
                        shell.open_live_server_in_browser(cx);
                    });
                    let opened_explicit_url = opened_urls
                        .lock()
                        .unwrap()
                        .first()
                        .is_some_and(|u| u.starts_with("http://127.0.0.1:5512/"));

                    let _ = window.update(cx, |shell, _, cx| {
                        shell.stop_live_server(cx);
                    });
                    for _ in 0..40 {
                        if cx
                            .update(|cx| {
                                matches!(
                                    view.read(cx).live_server.status,
                                    LiveServerStatus::Stopped
                                )
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                    }
                    let stopped_explicitly = cx
                        .update(|cx| view.read(cx).live_server.pill_label() == "Go Live")
                        .unwrap_or(false)
                        && stopped_count.load(Ordering::Acquire) == 1;

                    conflict_mode.store(true, Ordering::Release);
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.live_server.desired_port = 5512;
                        shell.start_live_server(cx);
                    });
                    for _ in 0..40 {
                        if cx
                            .update(|cx| {
                                matches!(
                                    view.read(cx).live_server.status,
                                    LiveServerStatus::Error(_)
                                )
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                    }
                    let conflict_handled = cx
                        .update(|cx| view.read(cx).live_server.pill_label() == "Go Live (Error)")
                        .unwrap_or(false);

                    conflict_mode.store(false, Ordering::Release);
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.live_server.desired_port = 0;
                        shell.start_live_server(cx);
                    });
                    for _ in 0..40 {
                        if cx
                            .update(|cx| view.read(cx).live_server.is_running())
                            .unwrap_or(false)
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                    }
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.apply_loaded_workspace(
                            LoadedWorkspaceLaunch {
                                backend: next_backend,
                                canonical_root: PathBuf::from("next-ws"),
                                restored: RestoredWorkspaceState::default(),
                                on_persist_state: None,
                            },
                            cx,
                        );
                    });
                    for _ in 0..40 {
                        if stopped_count.load(Ordering::Acquire) >= 2 {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                    }
                    let stopped_on_workspace_switch = cx
                        .update(|cx| !view.read(cx).live_server.is_running())
                        .unwrap_or(false)
                        && stopped_count.load(Ordering::Acquire) >= 2;

                    *summary_capture.lock().unwrap() = Some(A034Summary {
                        started_with_port_and_auto,
                        opened_explicit_url,
                        stopped_explicitly,
                        conflict_handled,
                        stopped_on_workspace_switch,
                    });
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        assert_eq!(
            summary_slot.lock().unwrap().as_ref(),
            Some(&A034Summary {
                started_with_port_and_auto: true,
                opened_explicit_url: true,
                stopped_explicitly: true,
                conflict_handled: true,
                stopped_on_workspace_switch: true,
            })
        );
    }

    #[test]
    fn persisted_state_filters_recovery_tabs_and_remaps_active_index() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "previous",
            Some(PathBuf::from("src/.nexo-save-1-1/previous")),
            Some("rec".into()),
            true,
        );
        let (t2, _) = mgr.open_tab(
            "main.rs",
            Some(PathBuf::from("src/main.rs")),
            Some("fn main() {}".into()),
            false,
        );
        let (t3, _) = mgr.open_tab(
            "lib.rs",
            Some(PathBuf::from("src/lib.rs")),
            Some("pub fn ok() {}".into()),
            false,
        );
        mgr.activate(t3);
        let snap = build_persisted_state(WorkspaceId(7), ThemeId::HighContrast, &mgr);
        assert_eq!(snap.workspace_id, WorkspaceId(7));
        assert_eq!(
            snap.preferences.theme.as_deref(),
            Some("nexo-high-contrast")
        );
        assert_eq!(
            snap.session.tabs,
            vec![PathBuf::from("src/main.rs"), PathBuf::from("src/lib.rs")]
        );
        assert_eq!(snap.session.active_tab, Some(1));

        mgr.activate(t1);
        let snap_when_recovery_active =
            build_persisted_state(WorkspaceId(7), ThemeId::Daylight, &mgr);
        assert_eq!(snap_when_recovery_active.session.active_tab, None);
        let _ = t2;
    }

    #[test]
    fn workspace_switch_guard_detects_dirty_and_saving_tabs() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab("a.rs", Some(PathBuf::from("a.rs")), Some("a".into()), false);
        let (t2, _) = mgr.open_tab("b.rs", Some(PathBuf::from("b.rs")), Some("b".into()), false);
        let mut ed1 = EditorModel::from_text("a");
        ed1.insert_text("!").unwrap();
        let ed2 = EditorModel::from_text("b");
        let _save_req = mgr.begin_save(t2, &ed2, false).unwrap();

        let (titles, dirty_ids, saving_ids) =
            collect_unsaved_for_switch(&mgr, |id| id == t1 && ed1.is_dirty());
        assert_eq!(titles, vec!["a.rs".to_string(), "b.rs".to_string()]);
        assert_eq!(dirty_ids, vec![t1]);
        assert_eq!(saving_ids, vec![t2]);
    }

    fn test_runtime(ws_id: u64) -> ShellRuntimeSnapshot {
        ShellRuntimeSnapshot {
            workspace_id: Some(WorkspaceId(ws_id)),
            epoch: 1,
            theme_id: ThemeId::Obsidian,
            focus_zone: FocusZone::EditorArea,
            active_tab: None,
            persist_seq: 0,
            explorer_mutation_in_flight: false,
        }
    }

    #[test]
    fn edit_during_deferred_workspace_load_invalidates_switch_and_preserves_workspace() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "a.rs",
            Some(PathBuf::from("a.rs")),
            Some("init".into()),
            false,
        );
        let mut ed = EditorModel::from_text("init");

        let mut coord = WorkspaceSwitchCoordinator::new();
        let runtime = test_runtime(10);
        let seq = coord.start_open(PathBuf::from("/ws-two"), runtime, false, &mgr, |_| {
            (ed.revision(), ed.is_dirty())
        });

        // User edits while WorkspaceOpenCallback is in flight off the UI thread.
        ed.insert_text("local edit").unwrap();

        let (target, validation) = coord
            .finish_open(seq, runtime, &mgr, |_| (ed.revision(), ed.is_dirty()))
            .expect("latest open finishes");
        assert_eq!(target, PathBuf::from("/ws-two"));
        assert!(matches!(
            validation,
            SwitchValidationResult::Invalidated { .. }
        ));
        assert!(mgr.tab(t1).is_some());
        assert!(ed.is_dirty());
    }

    #[test]
    fn save_started_during_deferred_workspace_load_invalidates_switch() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "a.rs",
            Some(PathBuf::from("a.rs")),
            Some("init".into()),
            false,
        );
        let ed = EditorModel::from_text("init");

        let mut coord = WorkspaceSwitchCoordinator::new();
        let runtime = test_runtime(10);
        let seq = coord.start_open(PathBuf::from("/ws-two"), runtime, false, &mgr, |_| {
            (ed.revision(), ed.is_dirty())
        });

        let _pending_save = mgr.begin_save(t1, &ed, false).unwrap();

        let (_, validation) = coord
            .finish_open(seq, runtime, &mgr, |_| (ed.revision(), ed.is_dirty()))
            .unwrap();
        assert!(matches!(
            validation,
            SwitchValidationResult::Invalidated { .. }
        ));
    }

    #[test]
    fn discard_authorization_rejects_further_edits_and_save_all_cancels_on_posterior_edit() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "a.rs",
            Some(PathBuf::from("a.rs")),
            Some("v1".into()),
            false,
        );
        let mut ed1 = EditorModel::from_text("v1");
        ed1.insert_text("+").unwrap();

        let mut coord = WorkspaceSwitchCoordinator::new();
        let runtime = test_runtime(10);
        // Authorized discard captures exact rev 1; editing to rev 2 invalidates it.
        let discard_seq = coord.start_open(PathBuf::from("/ws-two"), runtime, true, &mgr, |_| {
            (ed1.revision(), ed1.is_dirty())
        });
        ed1.insert_text("more").unwrap();
        let (_, validation) = coord
            .finish_open(discard_seq, runtime, &mgr, |_| {
                (ed1.revision(), ed1.is_dirty())
            })
            .unwrap();
        assert!(matches!(
            validation,
            SwitchValidationResult::Invalidated { .. }
        ));

        // Guardar todo y abrir: save succeeds then user edits before folder open completes.
        let save_req = mgr.begin_save(t1, &ed1, false).unwrap();
        coord.begin_save_all(PathBuf::from("/ws-two"));
        let outcome = crate::explorer::SaveOutcome {
            relative_path: PathBuf::from("a.rs"),
            saved_text: ed1.text().to_string(),
            recovery: PathBuf::from(".nexo-save-1/previous"),
        };
        assert!(matches!(
            mgr.complete_save(&save_req, Ok(outcome), Some(&mut ed1)),
            SaveCompletionEffect::SavedClean { .. }
        ));
        let ready_target = coord
            .evaluate_save_all_progress(&mgr, |_| (ed1.revision(), ed1.is_dirty()))
            .unwrap()
            .expect("all saves clean so load starts");
        let load_seq = coord.start_open(ready_target, runtime, false, &mgr, |_| {
            (ed1.revision(), ed1.is_dirty())
        });

        ed1.insert_text("posterior").unwrap();
        let (_, validation) = coord
            .finish_open(load_seq, runtime, &mgr, |_| {
                (ed1.revision(), ed1.is_dirty())
            })
            .unwrap();
        assert!(matches!(
            validation,
            SwitchValidationResult::Invalidated { .. }
        ));

        // Even if posterior edit happens while save_all is still waiting, pending switch cancels.
        let save_req2 = mgr.begin_save(t1, &ed1, false).unwrap();
        coord.begin_save_all(PathBuf::from("/ws-two"));
        ed1.insert_text("!").unwrap();
        let outcome2 = crate::explorer::SaveOutcome {
            relative_path: PathBuf::from("a.rs"),
            saved_text: "old".into(),
            recovery: PathBuf::from(".nexo-save-2/previous"),
        };
        let eff2 = mgr.complete_save(&save_req2, Ok(outcome2), Some(&mut ed1));
        assert!(matches!(
            eff2,
            SaveCompletionEffect::SavedWithSubsequentEdits { .. }
        ));
        assert!(
            coord
                .evaluate_save_all_progress(&mgr, |_| (ed1.revision(), ed1.is_dirty()))
                .is_err()
        );
    }

    #[test]
    fn ordered_persistence_never_overwrites_newer_snapshot_and_flushes_before_reopen() {
        let queue = OrderedPersistenceQueue::new();
        let started_first = Arc::new((Mutex::new(false), Condvar::new()));
        let allow_first_finish = Arc::new((Mutex::new(false), Condvar::new()));
        type PersistedSlot = Arc<Mutex<Option<(WorkspaceId, Option<String>, Vec<PathBuf>)>>>;
        let written: PersistedSlot = Arc::new(Mutex::new(None));
        let history_order = Arc::new(Mutex::new(Vec::<String>::new()));

        let s1 = ShellPersistedState {
            workspace_id: WorkspaceId(1),
            preferences: ShellPreferences {
                theme: Some("nexo-obsidian".into()),
            },
            session: ShellSessionSnapshot {
                tabs: vec![PathBuf::from("a.rs")],
                active_tab: Some(0),
            },
        };
        let s2 = ShellPersistedState {
            workspace_id: WorkspaceId(1),
            preferences: ShellPreferences {
                theme: Some("nexo-daylight".into()),
            },
            session: ShellSessionSnapshot {
                tabs: vec![PathBuf::from("a.rs"), PathBuf::from("b.rs")],
                active_tab: Some(1),
            },
        };
        let s3 = ShellPersistedState {
            workspace_id: WorkspaceId(1),
            preferences: ShellPreferences {
                theme: Some("nexo-high-contrast".into()),
            },
            session: ShellSessionSnapshot {
                tabs: vec![PathBuf::from("c.rs")],
                active_tab: Some(0),
            },
        };

        let st_flag = Arc::clone(&started_first);
        let rel_flag = Arc::clone(&allow_first_finish);
        let wr1 = Arc::clone(&written);
        let ho1 = Arc::clone(&history_order);
        let cb_slow: StatePersistCallback = Arc::new(move |snap| {
            {
                let mut g = st_flag.0.lock().unwrap();
                *g = true;
                st_flag.1.notify_all();
            }
            {
                let mut g = rel_flag.0.lock().unwrap();
                while !*g {
                    g = rel_flag.1.wait(g).unwrap();
                }
            }
            *wr1.lock().unwrap() = Some((
                snap.workspace_id,
                snap.preferences.theme.clone(),
                snap.session.tabs.clone(),
            ));
            ho1.lock().unwrap().push("s1".into());
            Ok(())
        });

        let wr_fast = Arc::clone(&written);
        let ho_fast = Arc::clone(&history_order);
        let cb_fast: StatePersistCallback = Arc::new(move |snap| {
            *wr_fast.lock().unwrap() = Some((
                snap.workspace_id,
                snap.preferences.theme.clone(),
                snap.session.tabs.clone(),
            ));
            ho_fast
                .lock()
                .unwrap()
                .push(snap.preferences.theme.unwrap_or_else(|| "none".to_string()));
            Ok(())
        });

        queue.enqueue(1, s1, cb_slow).unwrap();
        {
            let mut g = started_first.0.lock().unwrap();
            while !*g {
                g = started_first.1.wait(g).unwrap();
            }
        }
        // Enqueue s2 then s3 while s1 is stalled: s2 coalesces into s3, neither runs before s1.
        queue.enqueue(1, s2, cb_fast.clone()).unwrap();
        queue.enqueue(1, s3, cb_fast.clone()).unwrap();

        {
            let mut g = allow_first_finish.0.lock().unwrap();
            *g = true;
            allow_first_finish.1.notify_all();
        }
        queue.flush();

        assert_eq!(
            written.lock().unwrap().as_ref(),
            Some(&(
                WorkspaceId(1),
                Some("nexo-high-contrast".to_string()),
                vec![PathBuf::from("c.rs")],
            ))
        );
        assert_eq!(
            *history_order.lock().unwrap(),
            vec!["s1", "nexo-high-contrast"]
        );

        // Simulate reopening the same root: flush sees s3 on disk before workspace #2 loads,
        // then workspace #2 (id=2, epoch=2) persists after reopened state without interference.
        queue.flush();
        let reopened_read = written.lock().unwrap().clone().unwrap();
        assert_eq!(reopened_read.1.as_deref(), Some("nexo-high-contrast"));

        let s_reopened = ShellPersistedState {
            workspace_id: WorkspaceId(2),
            preferences: ShellPreferences {
                theme: Some("nexo-daylight".into()),
            },
            session: ShellSessionSnapshot {
                tabs: vec![PathBuf::from("c.rs"), PathBuf::from("d.rs")],
                active_tab: Some(1),
            },
        };
        queue.enqueue(2, s_reopened, cb_fast).unwrap();
        assert_eq!(
            queue.shutdown_with_timeout(Duration::from_secs(2)),
            PersistDrainOutcome::Completed { error: None }
        );
        assert_eq!(
            written.lock().unwrap().as_ref(),
            Some(&(
                WorkspaceId(2),
                Some("nexo-daylight".to_string()),
                vec![PathBuf::from("c.rs"), PathBuf::from("d.rs")],
            ))
        );
    }

    #[test]
    fn persistence_drain_bounds_timeout_catches_panic_and_reports_stopped_worker() {
        let queue = OrderedPersistenceQueue::new();
        let snap = ShellPersistedState {
            workspace_id: WorkspaceId(9),
            preferences: ShellPreferences {
                theme: Some("nexo-obsidian".into()),
            },
            session: ShellSessionSnapshot::default(),
        };

        // 1. Panic in callback does not leave active_job stuck and surfaces explicit error.
        let panic_cb: StatePersistCallback = Arc::new(|_| -> Result<(), String> {
            panic!("boom");
        });
        queue.enqueue(1, snap.clone(), panic_cb).unwrap();
        let panic_res = queue.flush_with_timeout(Duration::from_secs(2));
        assert!(matches!(
            panic_res,
            PersistDrainOutcome::Completed { error: Some(_) }
        ));

        // 2. Hung callback returns TimedOut instead of blocking indefinitely.
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let st = Arc::clone(&started);
        let rel = Arc::clone(&release);
        let slow_cb: StatePersistCallback = Arc::new(move |_| {
            {
                let mut g = st.0.lock().unwrap();
                *g = true;
                st.1.notify_all();
            }
            let mut g = rel.0.lock().unwrap();
            while !*g {
                g = rel.1.wait(g).unwrap();
            }
            Ok(())
        });
        queue.enqueue(1, snap.clone(), slow_cb).unwrap();
        {
            let mut g = started.0.lock().unwrap();
            while !*g {
                g = started.1.wait(g).unwrap();
            }
        }
        assert_eq!(
            queue.flush_with_timeout(Duration::from_millis(25)),
            PersistDrainOutcome::TimedOut
        );
        {
            let mut g = release.0.lock().unwrap();
            *g = true;
            release.1.notify_all();
        }
        assert_eq!(
            queue.shutdown_with_timeout(Duration::from_secs(2)),
            PersistDrainOutcome::Completed { error: None }
        );

        // 3. Enqueueing after worker stopped returns Err without blocking.
        let ok_cb: StatePersistCallback = Arc::new(|_| Ok(()));
        assert!(queue.enqueue(1, snap, ok_cb).is_err());
    }

    #[test]
    fn reopen_same_root_invalidates_stale_restore_when_theme_focus_or_session_changes() {
        let mgr = TabManager::new();
        let initial_runtime = ShellRuntimeSnapshot {
            workspace_id: Some(WorkspaceId(4)),
            epoch: 1,
            theme_id: ThemeId::Obsidian,
            focus_zone: FocusZone::EditorArea,
            active_tab: None,
            persist_seq: 1,
            explorer_mutation_in_flight: false,
        };

        let mut coord = WorkspaceSwitchCoordinator::new();
        let seq = coord.start_open(
            PathBuf::from("/same-root"),
            initial_runtime,
            false,
            &mgr,
            |_| (Revision(0), false),
        );

        // User switches theme and focus zone while WorkspaceOpenCallback reads state.json.
        let mutated_runtime = ShellRuntimeSnapshot {
            theme_id: ThemeId::Daylight,
            focus_zone: FocusZone::PrimarySidebar,
            persist_seq: 2,
            ..initial_runtime
        };

        let (_, validation) = coord
            .finish_open(seq, mutated_runtime, &mgr, |_| (Revision(0), false))
            .unwrap();
        assert!(matches!(
            validation,
            SwitchValidationResult::Invalidated { .. }
        ));
    }

    #[test]
    fn exit_guard_blocks_dirty_and_saving_and_cancels_save_all_on_failure_or_edit() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "a.rs",
            Some(PathBuf::from("a.rs")),
            Some("v1".into()),
            false,
        );
        let mut ed1 = EditorModel::from_text("v1");
        ed1.insert_text("!").unwrap();

        let (dirty_titles, dirty_ids, saving_ids) =
            collect_unsaved_for_switch(&mgr, |id| id == t1 && ed1.is_dirty());
        assert_eq!(dirty_titles, vec!["a.rs".to_string()]);
        assert_eq!(dirty_ids, vec![t1]);
        assert!(saving_ids.is_empty());

        // Active save blocks silent exit and is reported in saving_tabs.
        let req = mgr.begin_save(t1, &ed1, false).unwrap();
        let (dirty_titles_2, _, saving_ids_2) =
            collect_unsaved_for_switch(&mgr, |id| id == t1 && ed1.is_dirty());
        assert_eq!(dirty_titles_2, vec!["a.rs".to_string()]);
        assert_eq!(saving_ids_2, vec![t1]);

        // Posterior edit while saving keeps dirty after completion and blocks exit.
        ed1.insert_text("?").unwrap();
        let outcome = crate::explorer::SaveOutcome {
            relative_path: PathBuf::from("a.rs"),
            saved_text: "v1!".into(),
            recovery: PathBuf::from(".nexo-save-9/previous"),
        };
        assert!(matches!(
            mgr.complete_save(&req, Ok(outcome), Some(&mut ed1)),
            SaveCompletionEffect::SavedWithSubsequentEdits { .. }
        ));
        assert!(ed1.is_dirty());
    }

    #[test]
    fn native_close_policy_is_fail_closed_and_unified_exit_handles_clean_dirty_and_retry_flows() {
        // 1. Fail-closed update failure: window stays open when update returns None or false.
        assert!(!fail_closed_close_result(None));
        assert!(!fail_closed_close_result(Some(false)));
        assert!(fail_closed_close_result(Some(true)));

        // 2. Normal clean exit authorizes persist drain and quits cleanly when drain succeeds.
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "clean.rs",
            Some(PathBuf::from("clean.rs")),
            Some("v1".into()),
            false,
        );
        let mut ed1 = EditorModel::from_text("v1");
        let runtime = test_runtime(10);

        let mut exit = ExitCoordinator::new();
        assert_eq!(
            exit.request_exit(runtime, &mgr, |_| (ed1.revision(), ed1.is_dirty())),
            ExitStep::StartPersistDrain {
                discard_dirty: false
            }
        );
        exit.mark_drain_started(Some(1));
        let after_clean = exit
            .finish_drain(
                PersistDrainOutcome::Completed { error: None },
                ShellRuntimeSnapshot {
                    persist_seq: 1,
                    ..runtime
                },
                &mgr,
                |_| (ed1.revision(), ed1.is_dirty()),
            )
            .unwrap();
        assert_eq!(after_clean, ExitStep::QuitNow);
        assert!(exit.authorized_to_quit);

        // 3. Native close with dirty doc blocks exit and prompts instead of quitting.
        ed1.insert_text("dirty").unwrap();
        let mut dirty_exit = ExitCoordinator::new();
        assert_eq!(
            dirty_exit.request_exit(runtime, &mgr, |_| (ed1.revision(), ed1.is_dirty())),
            ExitStep::KeepOpen
        );
        assert!(dirty_exit.prompt.is_some());
        assert!(!dirty_exit.authorized_to_quit);

        // 4. Persistence timeout followed by posterior edit invalidates BOTH retry and
        // exit-without-saving-session, preserving dirty document instead of discarding edits.
        let mut clean_mgr = TabManager::new();
        let (_t2, _) = clean_mgr.open_tab(
            "b.rs",
            Some(PathBuf::from("b.rs")),
            Some("base".into()),
            false,
        );
        let mut ed2 = EditorModel::from_text("base");
        let mut retry_exit = ExitCoordinator::new();
        assert_eq!(
            retry_exit.request_exit(runtime, &clean_mgr, |_| (ed2.revision(), ed2.is_dirty())),
            ExitStep::StartPersistDrain {
                discard_dirty: false
            }
        );
        retry_exit.mark_drain_started(Some(5));
        let drained_timeout = retry_exit
            .finish_drain(
                PersistDrainOutcome::TimedOut,
                ShellRuntimeSnapshot {
                    persist_seq: 5,
                    ..runtime
                },
                &clean_mgr,
                |_| (ed2.revision(), ed2.is_dirty()),
            )
            .unwrap();
        assert_eq!(drained_timeout, ExitStep::KeepOpen);
        assert!(
            retry_exit
                .prompt
                .as_ref()
                .and_then(|p| p.persist_error.as_ref())
                .is_some()
        );

        // User edits document while error modal is open -> both retry and skip-session reject!
        ed2.insert_text("!").unwrap();
        let rt5 = ShellRuntimeSnapshot {
            persist_seq: 5,
            ..runtime
        };
        assert!(
            retry_exit
                .retry_persist_and_exit(rt5, &clean_mgr, |_| (ed2.revision(), ed2.is_dirty()))
                .is_err()
        );
        assert!(
            retry_exit
                .exit_without_saving_session(rt5, &clean_mgr, |_| (ed2.revision(), ed2.is_dirty()))
                .is_err()
        );
        assert!(!retry_exit.authorized_to_quit);
        assert!(
            retry_exit
                .prompt
                .as_ref()
                .is_some_and(|p| !p.dirty_titles.is_empty())
        );

        // 5. Authorized discard is tied to exact revision; further edit invalidates it.
        let mut discard_exit = ExitCoordinator::new();
        assert_eq!(
            discard_exit
                .authorize_discard_and_exit(runtime, &mgr, |_| (ed1.revision(), ed1.is_dirty())),
            ExitStep::StartPersistDrain {
                discard_dirty: true
            }
        );
        ed1.insert_text("more").unwrap();
        assert!(
            discard_exit
                .exit_without_saving_session(runtime, &mgr, |_| (ed1.revision(), ed1.is_dirty()))
                .is_err()
        );
        assert!(!discard_exit.authorized_to_quit);

        // 6. Clean retry without edits succeeds and skips session only when clean/authorized.
        let mut skip_exit = ExitCoordinator::new();
        let ed_clean = EditorModel::from_text("base");
        let _ = skip_exit.request_exit(runtime, &clean_mgr, |_| {
            (ed_clean.revision(), ed_clean.is_dirty())
        });
        skip_exit.mark_drain_started(Some(7));
        let _ = skip_exit.finish_drain(
            PersistDrainOutcome::Completed {
                error: Some("disk full".into()),
            },
            ShellRuntimeSnapshot {
                persist_seq: 7,
                ..runtime
            },
            &clean_mgr,
            |_| (ed_clean.revision(), ed_clean.is_dirty()),
        );
        assert_eq!(
            skip_exit
                .exit_without_saving_session(
                    ShellRuntimeSnapshot {
                        persist_seq: 7,
                        ..runtime
                    },
                    &clean_mgr,
                    |_| (ed_clean.revision(), ed_clean.is_dirty()),
                )
                .unwrap(),
            ExitStep::QuitNow
        );
        let _ = t1;
    }

    #[test]
    fn deferred_removal_preserves_tab_edited_after_dispatch() {
        let mut mgr = TabManager::new();
        let (edited_id, _) = mgr.open_tab(
            "main.js",
            Some(PathBuf::from("js/main.js")),
            Some("v1".into()),
            false,
        );
        let (clean_id, _) = mgr.open_tab(
            "util.js",
            Some(PathBuf::from("js/util.js")),
            Some("u1".into()),
            false,
        );
        let mut ed_edited = EditorModel::from_text("v1");
        let ed_clean = EditorModel::from_text("u1");

        // Snapshot taken at dispatch time
        let mut snapshots = HashMap::new();
        snapshots.insert(
            edited_id,
            (
                mgr.tab(edited_id).unwrap().model_generation,
                ed_edited.revision(),
            ),
        );
        snapshots.insert(
            clean_id,
            (
                mgr.tab(clean_id).unwrap().model_generation,
                ed_clean.revision(),
            ),
        );
        let active_lock = ActiveExplorerMutation {
            workspace: (WorkspaceId(1), 1),
            op_seq: 1,
            locked_paths: vec![PathBuf::from("js")],
            tab_snapshots: snapshots.clone(),
        };
        assert!(crate::explorer_mutations_ui::locks_path(
            &active_lock.locked_paths,
            Path::new("js/main.js")
        ));
        assert!(locks_path_or_case_ambiguous(
            &active_lock.locked_paths,
            Path::new("JS/Main.js")
        ));

        // User edits `main.js` while worker is deferred
        ed_edited.insert_text("edited ").unwrap();
        mgr.set_dirty_status(edited_id, ed_edited.is_dirty());

        // Worker completes with Removed("js")
        let (closed, preserved) = mgr.close_clean_tabs_for_removed(Path::new("js"), |tab| {
            let (live_rev, live_dirty) = if tab.id == edited_id {
                (ed_edited.revision(), ed_edited.is_dirty())
            } else {
                (ed_clean.revision(), ed_clean.is_dirty())
            };
            if live_dirty || tab.is_saving {
                return false;
            }
            snapshots
                .get(&tab.id)
                .is_some_and(|&(doc_gen, rev)| tab.model_generation == doc_gen && live_rev == rev)
        });
        assert_eq!(closed, vec![clean_id]);
        assert_eq!(preserved, 1);
        assert!(mgr.tab(edited_id).is_some());
        assert!(mgr.tab(clean_id).is_none());
        assert_eq!(ed_edited.text(), "edited v1");
    }

    #[test]
    fn deferred_explorer_mutation_blocks_workspace_switch_ctrl_q_native_close_and_releases_stale_lock()
     {
        let mgr = TabManager::new();
        let mut active_lock = Some(ActiveExplorerMutation {
            workspace: (WorkspaceId(1), 1),
            op_seq: 7,
            locked_paths: vec![PathBuf::from("src")],
            tab_snapshots: HashMap::new(),
        });

        // 1. Ctrl+O (WorkspaceSwitchCoordinator) started before mutation must be invalidated if a
        // mutation is active when finish_open runs.
        let mut switch_coord = WorkspaceSwitchCoordinator::new();
        let seq =
            switch_coord.start_open(PathBuf::from("other"), test_runtime(1), false, &mgr, |_| {
                (Revision(0), false)
            });
        let runtime_with_mutation = ShellRuntimeSnapshot {
            explorer_mutation_in_flight: true,
            ..test_runtime(1)
        };
        let (_, validation) = switch_coord
            .finish_open(seq, runtime_with_mutation, &mgr, |_| (Revision(0), false))
            .unwrap();
        assert!(matches!(
            validation,
            SwitchValidationResult::Invalidated { .. }
        ));

        // 2. Ctrl+Q and native window close (ExitCoordinator + fail_closed_close_result) must stay
        // open while an explorer mutation is in flight, even when all tabs are clean.
        let mut exit_coord = ExitCoordinator::new();
        assert_eq!(
            exit_coord.request_exit(runtime_with_mutation, &mgr, |_| (Revision(0), false)),
            ExitStep::KeepOpen
        );
        assert_eq!(
            exit_coord
                .authorize_discard_and_exit(runtime_with_mutation, &mgr, |_| (Revision(0), false)),
            ExitStep::KeepOpen
        );
        assert!(!fail_closed_close_result(Some(false)));

        // If persist drain was already running when a mutation started, finish_drain rejects exit.
        let mut drain_exit = ExitCoordinator::new();
        assert_eq!(
            drain_exit.request_exit(test_runtime(1), &mgr, |_| (Revision(0), false)),
            ExitStep::StartPersistDrain {
                discard_dirty: false
            }
        );
        drain_exit.mark_drain_started(Some(1));
        assert!(
            drain_exit
                .finish_drain(
                    PersistDrainOutcome::Completed { error: None },
                    runtime_with_mutation,
                    &mgr,
                    |_| (Revision(0), false),
                )
                .is_err()
        );

        // 3. Stale completion from previous workspace epoch must still release the lock owned by
        // op_seq=7 without applying the mutation to the new workspace.
        let resolved = take_explorer_mutation_on_completion(
            &mut active_lock,
            Some((WorkspaceId(2), 2)),
            8,
            (WorkspaceId(1), 1),
            7,
        );
        assert!(resolved.is_none());
        assert!(active_lock.is_none());

        // 4. Exact current-generation rename application never touches tabs with another
        // generation or different case.
        let mut rename_mgr = TabManager::new();
        let (exact_id, _) = rename_mgr.open_tab(
            "nota.txt",
            Some(PathBuf::from("sub/nota.txt")),
            Some("a".into()),
            false,
        );
        let (other_case_id, _) = rename_mgr.open_tab(
            "NOTA.txt",
            Some(PathBuf::from("sub/NOTA.txt")),
            Some("b".into()),
            false,
        );
        let mut rename_snaps = HashMap::new();
        rename_snaps.insert(
            exact_id,
            (
                rename_mgr.tab(exact_id).unwrap().model_generation + 1,
                Revision(0),
            ),
        );
        // Generation mismatch -> skipped
        assert!(
            rename_mgr
                .apply_explorer_rename_matching(
                    Path::new("sub/nota.txt"),
                    Path::new("sub/nueva.txt"),
                    |tab| rename_snaps
                        .get(&tab.id)
                        .is_some_and(|&(doc_gen, _)| tab.model_generation == doc_gen),
                )
                .is_empty()
        );
        // Matching generation -> updates only exact path
        rename_snaps.insert(
            exact_id,
            (
                rename_mgr.tab(exact_id).unwrap().model_generation,
                Revision(0),
            ),
        );
        assert_eq!(
            rename_mgr.apply_explorer_rename_matching(
                Path::new("sub/nota.txt"),
                Path::new("sub/nueva.txt"),
                |tab| rename_snaps
                    .get(&tab.id)
                    .is_some_and(|&(doc_gen, _)| tab.model_generation == doc_gen),
            ),
            vec![exact_id]
        );
        assert_eq!(
            rename_mgr.tab(exact_id).unwrap().relative_path.as_deref(),
            Some(Path::new("sub/nueva.txt"))
        );
        assert_eq!(
            rename_mgr
                .tab(other_case_id)
                .unwrap()
                .relative_path
                .as_deref(),
            Some(Path::new("sub/NOTA.txt"))
        );
    }

    #[test]
    fn welcome_screen_tokens_preserve_contrast_across_all_three_themes() {
        use crate::theme::wcag_contrast_ratio;

        for id in ThemeId::ALL {
            let theme = Theme::builtin(id);
            let t = &theme.tokens;
            assert!(
                wcag_contrast_ratio(t.fg_primary, t.bg_surface) >= 4.5,
                "{id:?}: primary text on welcome card"
            );
            assert!(
                wcag_contrast_ratio(t.fg_secondary, t.bg_surface) >= 4.5,
                "{id:?}: secondary text on welcome card"
            );
            assert!(
                wcag_contrast_ratio(t.fg_muted, t.bg_surface) >= 3.0,
                "{id:?}: muted text on welcome card"
            );
            assert!(
                wcag_contrast_ratio(t.accent_primary, t.bg_surface) >= 3.0,
                "{id:?}: nexo mark accent on welcome card"
            );
            assert!(
                wcag_contrast_ratio(t.fg_inverse, t.accent_primary) >= 3.0,
                "{id:?}: primary CTA label on accent button"
            );
            assert!(
                wcag_contrast_ratio(t.status_danger, t.bg_subtle) >= 3.0,
                "{id:?}: open-project error banner on subtle surface"
            );
        }
    }

    #[test]
    fn gpui_global_search_navigate_preview_and_replace_flow() {
        let backend = Arc::new(InMemoryWorkspaceBackend::empty("angular-ws"));
        backend.insert_file(
            "src/app/app.component.ts",
            "export const label = 'café';\r\n",
        );
        backend.insert_file("src/app/app.component.html", "<span>café ☕</span>\n");
        backend.insert_file("src/app/app.component.css", "/* café */\n");
        backend.insert_file("node_modules/ignored/index.ts", "const ignored = 'café';\n");

        let result_slot: Arc<Mutex<Option<(String, String, bool)>>> = Arc::new(Mutex::new(None));
        let result_capture = Arc::clone(&result_slot);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.initial_backend = Some(backend.clone());
                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);

                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        move |window, cx| {
                            let view = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(view.clone());
                            view
                        },
                    )
                    .expect("open offscreen shell window");

                let view = view_slot.lock().unwrap().take().expect("view created");
                let any_window: gpui::AnyWindowHandle = window.into();
                let _ = window.update(cx, |shell, window, cx| {
                    shell.open_global_search_panel(window, cx);
                    shell.open_workspace_file(
                        PathBuf::from("src/app/app.component.ts"),
                        false,
                        true,
                        cx,
                    );
                    shell
                        .search_query_input
                        .update(cx, |inp, cx| inp.set_text("café", false, cx));
                });
                let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));

                let async_backend = Arc::clone(&backend);
                cx.spawn(async move |cx| {
                    // Wait briefly for initial open_workspace_file read to finish.
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let opened = cx
                            .update(|cx| {
                                view.read(cx)
                                    .tabs
                                    .find_by_path(Path::new("src/app/app.component.ts"))
                                    .is_some()
                            })
                            .unwrap_or(false);
                        if opened {
                            break;
                        }
                    }

                    // Trigger global search while open buffer is dirty (`café` present twice in tab).
                    let _ = window.update(cx, |shell, _, cx| {
                        if let Some(tab_id) = shell
                            .tabs
                            .find_by_path(Path::new("src/app/app.component.ts"))
                            && let Some(ed) = shell.editors.get(&tab_id).cloned()
                        {
                            ed.update(cx, |ed, cx| {
                                let end = ed.model.len_bytes();
                                let _ = ed.replace_ranges_bytes(
                                    None,
                                    vec![(end..end, "// café\r\n".into())],
                                    cx,
                                );
                            });
                        }
                        shell.trigger_global_search(cx);
                    });
                    let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));

                    for _ in 0..80 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let done = cx
                            .update(|cx| {
                                !view.read(cx).search.is_searching
                                    && view.read(cx).search.total_hits >= 4
                            })
                            .unwrap_or(false);
                        if done {
                            break;
                        }
                    }

                    // Navigate to HTML hit (disk file), check selection, then check stale rejection.
                    let html_hit = cx
                        .update(|cx| {
                            let shell = view.read(cx);
                            assert_eq!(
                                shell.search.total_hits, 4,
                                "2 open TS + 1 HTML + 1 CSS, node_modules excluded"
                            );
                            shell
                                .search
                                .groups
                                .iter()
                                .find(|g| g.display_path.ends_with(".html"))
                                .and_then(|g| g.hits.first().cloned())
                                .expect("html hit")
                        })
                        .expect("extract html hit");

                    let _ = window.update(cx, |shell, window, cx| {
                        shell.navigate_to_search_hit(html_hit.clone(), window, cx);
                    });

                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let html_open = cx
                            .update(|cx| {
                                view.read(cx)
                                    .tabs
                                    .find_by_path(Path::new("src/app/app.component.html"))
                                    .is_some()
                            })
                            .unwrap_or(false);
                        if html_open {
                            break;
                        }
                    }

                    let _ = window.update(cx, |shell, window, cx| {
                        let html_id = shell
                            .tabs
                            .find_by_path(Path::new("src/app/app.component.html"))
                            .expect("html tab opened");
                        let ed = shell.editors.get(&html_id).unwrap().read(cx);
                        let sel = ed.model.selection_range();
                        assert_eq!(ed.model.text().get(sel), Some("café"));

                        // Stale check: mutate TS tab then navigate with previous revision hit -> rejected cleanly.
                        let ts_hit = shell
                            .search
                            .groups
                            .iter()
                            .find(|g| g.display_path.ends_with(".ts"))
                            .and_then(|g| g.hits.first().cloned())
                            .expect("ts hit");
                        let ts_id = shell
                            .tabs
                            .find_by_path(Path::new("src/app/app.component.ts"))
                            .unwrap();
                        let ts_ed = shell.editors.get(&ts_id).unwrap().clone();
                        ts_ed.update(cx, |ed, cx| {
                            let _ =
                                ed.replace_ranges_bytes(None, vec![(0..0, "// edit\n".into())], cx);
                        });
                        shell.navigate_to_search_hit(ts_hit.clone(), window, cx);
                        let marked_stale = shell
                            .search
                            .groups
                            .iter()
                            .flat_map(|g| g.hits.iter())
                            .find(|h| h.id == ts_hit.id)
                            .is_some_and(|h| h.stale);
                        assert!(marked_stale);
                        let _ = ts_ed.update(cx, |ed, cx| {
                            let res = ed.model.undo();
                            cx.notify();
                            res
                        });
                    });
                    let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));

                    // Preview & apply replacement across open tabs (TS+HTML) and closed disk file (CSS).
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.trigger_global_search(cx);
                    });
                    for _ in 0..80 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let done = cx
                            .update(|cx| {
                                !view.read(cx).search.is_searching
                                    && view.read(cx).search.total_hits == 4
                            })
                            .unwrap_or(false);
                        if done {
                            break;
                        }
                    }
                    let _ = window.update(cx, |shell, window, cx| {
                        shell
                            .search_replace_input
                            .update(cx, |inp, cx| inp.set_text("latte", false, cx));
                        shell.preview_global_replace(cx);
                        assert!(
                            shell
                                .search
                                .preview
                                .as_ref()
                                .is_some_and(|p| p.selected_count() == 4)
                        );
                        shell.apply_global_replace_preview(cx);
                        shell.open_local_find_bar(true, window, cx);
                    });
                    let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));
                    for _ in 0..80 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let replaced = cx
                            .update(|cx| view.read(cx).search.last_report.is_some())
                            .unwrap_or(false);
                        if replaced {
                            break;
                        }
                    }

                    // Verify atomic undo restores multiple replacements inside open TS tab in 1 step.
                    let ts_after_and_undo = cx
                        .update(|cx| {
                            let shell = view.read(cx);
                            let html_id = shell
                                .tabs
                                .find_by_path(Path::new("src/app/app.component.html"))
                                .unwrap();
                            let html_open_text =
                                shell.editors[&html_id].read(cx).model.text().to_string();
                            let ts_id = shell
                                .tabs
                                .find_by_path(Path::new("src/app/app.component.ts"))
                                .unwrap();
                            (ts_id, html_open_text)
                        })
                        .unwrap();

                    let ts_undo_ok = window
                        .update(cx, |shell, _, cx| {
                            let ed = shell.editors.get(&ts_after_and_undo.0).unwrap().clone();
                            ed.update(cx, |ed, cx| {
                                let replaced_text = ed.model.text().to_string();
                                assert!(replaced_text.contains("latte"));
                                assert!(!replaced_text.contains("café"));
                                assert!(ed.model.undo().unwrap());
                                let undone = ed.model.text().to_string();
                                cx.notify();
                                undone == "export const label = 'café';\r\n// café\r\n"
                            })
                        })
                        .unwrap_or(false);

                    let css_disk = async_backend
                        .read(Path::new("src/app/app.component.css"))
                        .unwrap()
                        .text;
                    *result_capture.lock().unwrap() =
                        Some((ts_after_and_undo.1, css_disk, ts_undo_ok));
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        assert_eq!(
            result_slot.lock().unwrap().as_ref(),
            Some(&(
                "<span>latte ☕</span>\n".to_string(),
                "/* latte */\n".to_string(),
                true
            ))
        );
    }

    #[test]
    fn gpui_workspace_update_keeps_expansion_and_selection() {
        let backend = Arc::new(InMemoryWorkspaceBackend::empty("watch"));
        backend.insert_file("src/keep.ts", "keep");
        let observed = Arc::new(Mutex::new(None));
        let output = observed.clone();
        Application::new().with_assets(NexoAssets).run(move |cx| {
            bind_shell_keys(cx);
            let mut config = ShellLaunchConfig::production(ShellOptions::default());
            config.initial_backend = Some(backend.clone());
            let window = cx
                .open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    move |window, cx| {
                        cx.new(|cx| NexoShellView::new_with_config(config, window, cx))
                    },
                )
                .unwrap();
            window
                .update(cx, |view, _, cx| {
                    for dir in [Path::new(""), Path::new("src")] {
                        let (entries, recovery) =
                            fetch_directory_snapshot(backend.as_ref(), dir).unwrap();
                        view.explorer
                            .apply_directory_listing(dir, entries, recovery);
                    }
                    view.explorer.expand_dir(Path::new("src"));
                    view.explorer.selected_path = Some("src/keep.ts".into());
                    backend.insert_file("src/download/index.ts", "new");
                    view.apply_workspace_tree_update(
                        WorkspaceTreeUpdate {
                            changed_parents: Some([PathBuf::from("src")].into()),
                            quick_open_files: Some(vec![
                                "src/download/index.ts".into(),
                                "src/keep.ts".into(),
                            ]),
                        },
                        cx,
                    );
                })
                .unwrap();
            cx.spawn(async move |cx| {
                for _ in 0..100 {
                    let found = window
                        .update(cx, |view, _, _| {
                            view.explorer
                                .visible_rows
                                .iter()
                                .any(|row| row.relative_path == Path::new("src/download"))
                                .then(|| {
                                    (
                                        view.explorer.is_expanded(Path::new("src")),
                                        view.explorer.selected_path.clone(),
                                        view.quick_open_files
                                            .contains(&PathBuf::from("src/download/index.ts")),
                                    )
                                })
                        })
                        .unwrap();
                    if let Some(found) = found {
                        *output.lock().unwrap() = Some(found);
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                cx.update(|cx| cx.quit()).ok();
            })
            .detach();
        });
        assert_eq!(
            *observed.lock().unwrap(),
            Some((true, Some("src/keep.ts".into()), true))
        );
    }

    #[test]
    fn gpui_search_preserves_case_distinct_file_identities() {
        #[derive(Debug, Eq, PartialEq)]
        struct CaseSearchOutcome {
            groups_len: usize,
            preview_len: usize,
            upper_open_text: String,
            upper_disk: String,
            lower_disk: String,
        }

        let backend = Arc::new(InMemoryWorkspaceBackend::empty("case-identity-ws"));
        backend.insert_file("src/A.ts", "export const token = 'needle';\n");
        backend.insert_file("src/a.ts", "export const token = 'needle';\n");

        let result_slot: Arc<Mutex<Option<CaseSearchOutcome>>> = Arc::new(Mutex::new(None));
        let result_capture = Arc::clone(&result_slot);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.initial_backend = Some(backend.clone());
                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);

                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        move |window, cx| {
                            let view = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(view.clone());
                            view
                        },
                    )
                    .expect("open offscreen shell window");

                let view = view_slot.lock().unwrap().take().expect("view created");
                let any_window: gpui::AnyWindowHandle = window.into();
                let _ = window.update(cx, |shell, window, cx| {
                    shell.open_global_search_panel(window, cx);
                    shell.open_workspace_file(PathBuf::from("src/A.ts"), false, true, cx);
                    shell
                        .search_query_input
                        .update(cx, |inp, cx| inp.set_text("needle", false, cx));
                });
                let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));

                let async_backend = Arc::clone(&backend);
                cx.spawn(async move |cx| {
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let opened = cx
                            .update(|cx| {
                                view.read(cx)
                                    .tabs
                                    .find_by_path(Path::new("src/A.ts"))
                                    .is_some()
                            })
                            .unwrap_or(false);
                        if opened {
                            break;
                        }
                    }

                    let _ = window.update(cx, |shell, _, cx| {
                        shell.trigger_global_search(cx);
                    });
                    for _ in 0..80 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let done = cx
                            .update(|cx| {
                                !view.read(cx).search.is_searching
                                    && view.read(cx).search.groups.len() == 2
                            })
                            .unwrap_or(false);
                        if done {
                            break;
                        }
                    }

                    let counts = window
                        .update(cx, |shell, _, cx| {
                            let groups_len = shell.search.groups.len();
                            shell
                                .search_replace_input
                                .update(cx, |inp, cx| inp.set_text("patched", false, cx));
                            shell.preview_global_replace(cx);
                            let preview_len = shell
                                .search
                                .preview
                                .as_ref()
                                .map(|p| p.files.len())
                                .unwrap_or(0);
                            let upper_idx = shell
                                .search
                                .preview
                                .as_ref()
                                .and_then(|p| {
                                    p.files.iter().position(|f| f.display_path == "src/A.ts")
                                })
                                .expect("upper file in preview");
                            let lower_idx = shell
                                .search
                                .preview
                                .as_ref()
                                .and_then(|p| {
                                    p.files.iter().position(|f| f.display_path == "src/a.ts")
                                })
                                .expect("lower file in preview");
                            assert!(
                                shell.search.preview.as_ref().unwrap().files[upper_idx]
                                    .from_open_buffer
                            );
                            assert!(
                                !shell.search.preview.as_ref().unwrap().files[lower_idx]
                                    .from_open_buffer
                            );
                            // Uncheck src/A.ts so only src/a.ts is replaced.
                            shell.search.toggle_preview_file(upper_idx);
                            assert_eq!(shell.search.preview.as_ref().unwrap().selected_count(), 1);
                            shell.apply_global_replace_preview(cx);
                            (groups_len, preview_len)
                        })
                        .unwrap();

                    for _ in 0..80 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let replaced = cx
                            .update(|cx| view.read(cx).search.last_report.is_some())
                            .unwrap_or(false);
                        if replaced {
                            break;
                        }
                    }

                    let upper_open_text = cx
                        .update(|cx| {
                            let shell = view.read(cx);
                            let upper_id = shell
                                .tabs
                                .find_by_path(Path::new("src/A.ts"))
                                .expect("A.ts still open");
                            shell.editors[&upper_id].read(cx).model.text().to_string()
                        })
                        .unwrap();
                    let upper_disk = async_backend.read(Path::new("src/A.ts")).unwrap().text;
                    let lower_disk = async_backend.read(Path::new("src/a.ts")).unwrap().text;

                    *result_capture.lock().unwrap() = Some(CaseSearchOutcome {
                        groups_len: counts.0,
                        preview_len: counts.1,
                        upper_open_text,
                        upper_disk,
                        lower_disk,
                    });
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        assert_eq!(
            result_slot.lock().unwrap().as_ref(),
            Some(&CaseSearchOutcome {
                groups_len: 2,
                preview_len: 2,
                upper_open_text: "export const token = 'needle';\n".to_string(),
                upper_disk: "export const token = 'needle';\n".to_string(),
                lower_disk: "export const token = 'patched';\n".to_string(),
            })
        );
    }

    #[test]
    fn gpui_formatter_shift_alt_f_indicator_stale_discard_atomic_undo_and_approval() {
        use nexo_contracts::formatter::{
            FormatJob, FormatResult, FormatterApproval, FormatterInstallation,
        };
        use nexo_contracts::{Edit, TextRange};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct MockFormatterService {
            approved: AtomicBool,
            delay_ms: AtomicUsize,
            approve_calls: AtomicUsize,
        }
        struct MockFormatJob {
            req: FormatRequest,
            approved: bool,
            delay_ms: usize,
        }
        impl FormatJob for MockFormatJob {
            fn wait(self: Box<Self>) -> Result<FormatResult, FormatError> {
                if self.delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(self.delay_ms as u64));
                }
                if !self.approved {
                    return Err(FormatError::ApprovalRequired);
                }
                let next = self.req.text.replace("  ", " ");
                let edit = (next != *self.req.text).then(|| Edit {
                    range: TextRange(0..self.req.text.len()),
                    replacement: next,
                });
                Ok(FormatResult::new(self.req.version, edit))
            }
        }
        impl FormatterService for MockFormatterService {
            fn inspect(
                &self,
                installation: FormatterInstallation,
                version: String,
                _: Option<&Path>,
            ) -> Result<FormatterApproval, FormatError> {
                Ok(FormatterApproval {
                    installation,
                    version,
                    sha256: [0x5A; 32],
                })
            }
            fn approve(
                &self,
                approval: &FormatterApproval,
                _: Option<&Path>,
            ) -> Result<(), FormatError> {
                assert_eq!(approval.sha256, [0x5A; 32]);
                self.approve_calls.fetch_add(1, Ordering::SeqCst);
                self.approved.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn submit(
                &self,
                _: FormatProviderId,
                request: FormatRequest,
            ) -> Result<Box<dyn FormatJob>, FormatError> {
                Ok(Box::new(MockFormatJob {
                    approved: self.approved.load(Ordering::SeqCst),
                    delay_ms: self.delay_ms.load(Ordering::SeqCst),
                    req: request,
                }))
            }
        }

        let service = Arc::new(MockFormatterService {
            approved: AtomicBool::new(false),
            delay_ms: AtomicUsize::new(40),
            approve_calls: AtomicUsize::new(0),
        });
        let backend = Arc::new(InMemoryWorkspaceBackend::empty("fmt-ws"));
        backend.insert_file("src/app.ts", "const  x =  1;\nconst  café =  2;\n");

        #[derive(Debug, PartialEq, Eq)]
        struct FormatterGpuiOutcome {
            stale_preserved: bool,
            formatted_ok: bool,
            undo_ok: bool,
            saved_original: bool,
            approve_calls: usize,
        }
        let outcome_slot: Arc<Mutex<Option<FormatterGpuiOutcome>>> = Arc::new(Mutex::new(None));
        let outcome_capture = Arc::clone(&outcome_slot);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.initial_backend = Some(backend.clone());
                cfg.formatter = Some(service.clone());
                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);

                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        move |window, cx| {
                            let view = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(view.clone());
                            view
                        },
                    )
                    .expect("open offscreen formatter window");

                let view = view_slot.lock().unwrap().take().expect("view created");
                let any_window: gpui::AnyWindowHandle = window.into();
                let _ = window.update(cx, |shell, _, cx| {
                    shell.open_workspace_file(PathBuf::from("src/app.ts"), false, true, cx);
                });
                let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));

                let async_service = Arc::clone(&service);
                let async_backend = Arc::clone(&backend);
                cx.spawn(async move |cx| {
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let ready = cx
                            .update(|cx| {
                                view.read(cx)
                                    .tabs
                                    .find_by_path(Path::new("src/app.ts"))
                                    .is_some()
                            })
                            .unwrap_or(false);
                        if ready {
                            break;
                        }
                    }

                    // 1) Unapproved provider -> ApprovalRequired opens modal -> inspect -> approve.
                    let _ = window.update(cx, |shell, window, cx| {
                        shell.on_format_document(&FormatDocument, window, cx);
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let opened = cx
                            .update(|cx| view.read(cx).formatter_ui.approval_modal.is_some())
                            .unwrap_or(false);
                        if opened {
                            break;
                        }
                    }
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.formatter_ui.set_provider(FormatProviderId::Biome);
                        if let Some(m) = shell.formatter_ui.approval_modal.as_mut() {
                            m.provider = FormatProviderId::Biome;
                        }
                        shell
                            .fmt_input_a
                            .update(cx, |i, cx| i.set_text("C:\\tools\\biome.exe", false, cx));
                        shell
                            .fmt_input_ver
                            .update(cx, |i, cx| i.set_text("2.6.9", false, cx));
                        shell.inspect_formatter_approval(cx);
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let has_proposal = cx
                            .update(|cx| {
                                view.read(cx)
                                    .formatter_ui
                                    .approval_modal
                                    .as_ref()
                                    .is_some_and(|m| {
                                        matches!(m.stage, FormatterApprovalStage::Proposal(_))
                                    })
                            })
                            .unwrap_or(false);
                        if has_proposal {
                            break;
                        }
                    }
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.confirm_formatter_approval(cx);
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let approved_done = cx
                            .update(|cx| view.read(cx).formatter_ui.approval_modal.is_none())
                            .unwrap_or(false);
                        if approved_done {
                            break;
                        }
                    }

                    // 2) Dispatch FormatDocument -> check indicator & stale discard when typing during flight.
                    let _ = window.update(cx, |shell, window, cx| {
                        shell.on_format_document(&FormatDocument, window, cx);
                        assert!(shell.formatter_ui.is_formatting());
                        let tab_id = shell.tabs.active.unwrap();
                        let ed = shell.editors[&tab_id].clone();
                        ed.update(cx, |ed, cx| {
                            let _ = ed.model.replace_range_bytes(0..0, "// edited\n");
                            cx.notify();
                        });
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let finished = cx
                            .update(|cx| !view.read(cx).formatter_ui.is_formatting())
                            .unwrap_or(false);
                        if finished {
                            break;
                        }
                    }
                    let stale_preserved = cx
                        .update(|cx| {
                            let shell = view.read(cx);
                            let tab_id = shell.tabs.active.unwrap();
                            let txt = shell.editors[&tab_id].read(cx).model.text().to_string();
                            txt.starts_with("// edited\n")
                                && shell.formatter_ui.last_error.is_some()
                        })
                        .unwrap_or(false);

                    // 3) Clean format + single atomic undo.
                    async_service.delay_ms.store(0, Ordering::SeqCst);
                    let _ = window.update(cx, |shell, window, cx| {
                        shell.on_format_document(&FormatDocument, window, cx);
                    });
                    let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                        let finished = cx
                            .update(|cx| !view.read(cx).formatter_ui.is_formatting())
                            .unwrap_or(false);
                        if finished {
                            break;
                        }
                    }
                    let (formatted_ok, undo_ok) = window
                        .update(cx, |shell, _, cx| {
                            let tab_id = shell.tabs.active.unwrap();
                            let ed = shell.editors[&tab_id].clone();
                            ed.update(cx, |ed, cx| {
                                let after_fmt = ed.model.text().to_string();
                                let fmt_ok =
                                    after_fmt == "// edited\nconst x = 1;\nconst café = 2;\n";
                                let undone = ed.model.undo().unwrap_or(false);
                                let after_undo = ed.model.text().to_string();
                                cx.notify();
                                (
                                    fmt_ok,
                                    undone
                                        && after_undo
                                            == "// edited\nconst  x =  1;\nconst  café =  2;\n",
                                )
                            })
                        })
                        .unwrap_or((false, false));

                    // An unapproved provider must not swallow a requested save.
                    async_service.approved.store(false, Ordering::SeqCst);
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.formatter_ui.format_on_save = true;
                        shell.save_tab(shell.tabs.active.unwrap(), false, cx);
                    });
                    let mut saved_original = false;
                    for _ in 0..80 {
                        if async_backend
                            .read(Path::new("src/app.ts"))
                            .is_ok_and(|opened| {
                                opened.text == "// edited\nconst  x =  1;\nconst  café =  2;\n"
                            })
                        {
                            saved_original = true;
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(15))
                            .await;
                    }
                    let calls = async_service.approve_calls.load(Ordering::SeqCst);
                    *outcome_capture.lock().unwrap() = Some(FormatterGpuiOutcome {
                        stale_preserved,
                        formatted_ok,
                        undo_ok,
                        saved_original,
                        approve_calls: calls,
                    });
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        assert_eq!(
            outcome_slot.lock().unwrap().as_ref(),
            Some(&FormatterGpuiOutcome {
                stale_preserved: true,
                formatted_ok: true,
                undo_ok: true,
                saved_original: true,
                approve_calls: 1,
            })
        );
    }

    #[test]
    fn gpui_recent_workspaces_welcome_open_missing_and_forget() {
        let valid_dir = std::env::temp_dir().join("nexo-gpui-recent-valid");
        let missing_dir = std::env::temp_dir().join("nexo-gpui-recent-missing-999");
        std::fs::create_dir_all(&valid_dir).unwrap();
        let _ = std::fs::remove_dir_all(&missing_dir);

        struct MockRecent {
            paths: Mutex<Vec<PathBuf>>,
        }
        impl RecentWorkspaceService for MockRecent {
            fn list(&self) -> std::io::Result<Vec<PathBuf>> {
                Ok(self.paths.lock().unwrap().clone())
            }
            fn forget(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
                let mut g = self.paths.lock().unwrap();
                g.retain(|p| p != path);
                Ok(g.clone())
            }
        }

        let recent_svc = Arc::new(MockRecent {
            paths: Mutex::new(vec![missing_dir.clone(), valid_dir.clone()]),
        });
        let loaded_backend = Arc::new(InMemoryWorkspaceBackend::empty("reopened-ws"));
        let opened_paths: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
        let opened_capture = Arc::clone(&opened_paths);
        let valid_dir_cb = valid_dir.clone();
        #[derive(Debug, PartialEq, Eq)]
        struct RecentGpuiSummary {
            remaining: usize,
            has_backend: bool,
            workspace_name: String,
            open_calls: usize,
        }
        let result_slot: Arc<Mutex<Option<RecentGpuiSummary>>> = Arc::new(Mutex::new(None));
        let result_capture = Arc::clone(&result_slot);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.recent_workspaces = Some(recent_svc.clone());
                cfg.open_workspace = Some(Arc::new(move |root: &Path| {
                    opened_capture.lock().unwrap().push(root.to_path_buf());
                    if root == valid_dir_cb {
                        Ok(LoadedWorkspaceLaunch {
                            canonical_root: valid_dir_cb.clone(),
                            backend: loaded_backend.clone(),
                            restored: RestoredWorkspaceState::default(),
                            on_persist_state: None,
                        })
                    } else {
                        Err("ruta ausente".into())
                    }
                }));

                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);
                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        move |window, cx| {
                            let view = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(view.clone());
                            view
                        },
                    )
                    .expect("open offscreen welcome window");

                let view = view_slot.lock().unwrap().take().expect("view created");
                let any_window: gpui::AnyWindowHandle = window.into();
                let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));

                cx.spawn(async move |cx| {
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let loaded = cx
                            .update(|cx| !view.read(cx).recent_state.loading)
                            .unwrap_or(false);
                        if loaded {
                            break;
                        }
                    }

                    // Attempting to open missing entry reports error cleanly & keeps state safe, then forget removes it.
                    let _ = window.update(cx, |shell, _, cx| {
                        let missing = shell.recent_state.items[0].clone();
                        assert!(!missing.available);
                        shell.open_recent_workspace(&missing, cx);
                        assert!(shell.welcome_open_error.is_some());
                        shell.forget_recent_entry(missing.path, cx);
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let forgotten = cx
                            .update(|cx| {
                                let st = &view.read(cx).recent_state;
                                !st.loading && st.items.len() == 1
                            })
                            .unwrap_or(false);
                        if forgotten {
                            break;
                        }
                    }

                    // Activate valid recent workspace -> switches cleanly.
                    let _ = window.update(cx, |shell, _, cx| {
                        let valid = shell.recent_state.items[0].clone();
                        assert!(valid.available);
                        shell.open_recent_workspace(&valid, cx);
                    });
                    let _ = cx.update_window(any_window, |_, window, cx| window.draw(cx));
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        let switched = cx
                            .update(|cx| view.read(cx).backend.is_some())
                            .unwrap_or(false);
                        if switched {
                            break;
                        }
                    }

                    let summary = cx
                        .update(|cx| {
                            let s = view.read(cx);
                            RecentGpuiSummary {
                                remaining: s.recent_state.items.len(),
                                has_backend: s.backend.is_some(),
                                workspace_name: s.workspace_display_name().to_string(),
                                open_calls: opened_paths.lock().unwrap().len(),
                            }
                        })
                        .unwrap();
                    *result_capture.lock().unwrap() = Some(summary);
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        let _ = std::fs::remove_dir_all(&valid_dir);
        assert_eq!(
            result_slot.lock().unwrap().as_ref(),
            Some(&RecentGpuiSummary {
                remaining: 1,
                has_backend: true,
                workspace_name: "reopened-ws".to_string(),
                open_calls: 1,
            })
        );
    }

    #[test]
    fn gpui_quick_open_preserves_snapshot_revalidates_cancels_watch_and_keyboard_a11y() {
        use crate::explorer::{SaveFailure, SaveOutcome, WorkspaceEntry, WorkspaceTreeWatch};
        use gpui::Keystroke;
        use nexo_contracts::ServiceError;
        use std::sync::atomic::AtomicBool;

        struct FlakyQuickOpenBackend {
            id: WorkspaceId,
            inner: InMemoryWorkspaceBackend,
            fail_entries: AtomicBool,
            drop_watch_count: Arc<std::sync::atomic::AtomicUsize>,
        }
        struct DropWatch(Arc<std::sync::atomic::AtomicUsize>);
        impl Drop for DropWatch {
            fn drop(&mut self) {
                // Watch dropped.
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl WorkspaceBackend for FlakyQuickOpenBackend {
            fn workspace_id(&self) -> WorkspaceId {
                self.id
            }
            fn workspace_name(&self) -> &str {
                self.inner.workspace_name()
            }
            fn entries(&self, relative: &Path) -> Result<Vec<WorkspaceEntry>, ServiceError> {
                if self.fail_entries.load(Ordering::SeqCst) {
                    return Err(ServiceError::Io(std::io::ErrorKind::Other));
                }
                self.inner.entries(relative)
            }
            fn read(&self, relative: &Path) -> Result<OpenedWorkspaceFile, ServiceError> {
                self.inner.read(relative)
            }
            fn save(
                &self,
                relative: &Path,
                expected_baseline: &str,
                text: String,
            ) -> Result<SaveOutcome, SaveFailure> {
                self.inner.save(relative, expected_baseline, text)
            }
            fn watch_tree(&self) -> Option<WorkspaceTreeWatch> {
                let guard = DropWatch(Arc::clone(&self.drop_watch_count));
                Some(Box::new(move || {
                    let _keep = &guard;
                    None
                }))
            }
        }

        let watch_drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let inner_a = InMemoryWorkspaceBackend::empty("ws-a22-alpha");
        inner_a.insert_file("src/alpha.ts", "export const a = 1;");
        inner_a.insert_file("src/beta.ts", "export const b = 2;");
        let backend_a = Arc::new(FlakyQuickOpenBackend {
            id: WorkspaceId(2201),
            inner: inner_a,
            fail_entries: AtomicBool::new(false),
            drop_watch_count: Arc::clone(&watch_drops),
        });
        let backend_b = Arc::new(InMemoryWorkspaceBackend::empty("ws-a22-beta"));
        backend_b.insert_file("src/gamma.ts", "export const g = 3;");

        #[derive(Debug, PartialEq, Eq)]
        struct A022Summary {
            kept_snapshot_on_err: bool,
            revalidated_missing: bool,
            keyboard_splitter_ok: bool,
            settings_theme_ok: bool,
            escape_returned_editor: bool,
            switched_watch_canceled: bool,
        }
        let outcome: Arc<Mutex<Option<A022Summary>>> = Arc::new(Mutex::new(None));
        let outcome_capture = Arc::clone(&outcome);
        let b_switch = Arc::clone(&backend_b);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let bounds = Bounds::centered(None, size(px(1280.0), px(780.0)), cx);
                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.initial_backend = Some(backend_a.clone());
                let switch_dir = std::env::temp_dir().join("nexo-a022-switch");
                let _ = std::fs::create_dir_all(&switch_dir);
                cfg.open_workspace = Some(Arc::new(move |_| {
                    Ok(LoadedWorkspaceLaunch {
                        canonical_root: switch_dir.clone(),
                        backend: b_switch.clone(),
                        restored: RestoredWorkspaceState::default(),
                        on_persist_state: None,
                    })
                }));

                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);
                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        move |window, cx| {
                            let view = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(view.clone());
                            view
                        },
                    )
                    .expect("open offscreen window");
                let view = view_slot.lock().unwrap().take().expect("view");
                let any_window: gpui::AnyWindowHandle = window.into();

                // Keyboard splitters, Settings theme navigation, and Escape returning focus to EditorArea.
                let keyboard_summary = cx
                    .update_window(any_window, |_, w, cx| {
                        view.update(cx, |shell, cx| {
                            shell.state.apply_viewport(1280.0, 780.0);
                            shell.state.primary_width = 260.0;
                            cx.notify();
                        });
                        let _ = w.draw(cx);
                        let before_w = view.read(cx).state.primary_width;
                        let grow_ok =
                            w.dispatch_keystroke(Keystroke::parse("ctrl-alt-right").unwrap(), cx);
                        let grown_w = view.read(cx).state.primary_width;
                        let reset_ok =
                            w.dispatch_keystroke(Keystroke::parse("ctrl-alt-0").unwrap(), cx);
                        let reset_w = view.read(cx).state.primary_width;
                        let keyboard_splitter_ok = grow_ok
                            && reset_ok
                            && grown_w > before_w
                            && (reset_w - before_w).abs() < 0.1;

                        view.update(cx, |shell, cx| {
                            shell.state.active_sidebar = SidebarView::Settings;
                            shell.state.focus_zone = FocusZone::PrimarySidebar;
                            cx.notify();
                        });
                        let _ = w.draw(cx);
                        view.update(cx, |shell, cx| shell.focus_active_zone(w, cx));
                        let _ = w.draw(cx);
                        let down_ok = w.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx);
                        let enter_ok = w.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
                        let theme_now = view.read(cx).state.theme_id;
                        let settings_theme_ok =
                            down_ok && enter_ok && theme_now == ThemeId::Daylight;

                        let _ = w.draw(cx);
                        let esc_ok = w.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
                        let fz_now = view.read(cx).state.focus_zone;
                        let escape_returned_editor = esc_ok && fz_now == FocusZone::EditorArea;

                        (
                            keyboard_splitter_ok,
                            settings_theme_ok,
                            escape_returned_editor,
                        )
                    })
                    .unwrap_or((false, false, false));

                let b_a_err = Arc::clone(&backend_a);
                cx.spawn(async move |cx| {
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| view.read(cx).quick_open_files.len() == 2)
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }

                    // 1) Transient scan error preserves last valid Quick Open snapshot.
                    b_a_err.fail_entries.store(true, Ordering::SeqCst);
                    let _ = window.update(cx, |shell, _, cx| shell.refresh_quick_open_index(cx));
                    for _ in 0..30 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| view.read(cx).explorer.last_error.is_some())
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let kept_snapshot_on_err = cx
                        .update(|cx| view.read(cx).quick_open_files.len() == 2)
                        .unwrap_or(false);

                    // 2) Revalidate Quick Open open path when file is missing on disk; open valid file.
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.open_workspace_file(PathBuf::from("src/deleted.ts"), false, true, cx);
                    });
                    for _ in 0..20 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                    }
                    let revalidated_missing = cx
                        .update(|cx| {
                            view.read(cx).tabs.tabs.is_empty()
                                && view.read(cx).explorer.last_error.is_some()
                        })
                        .unwrap_or(false);

                    let _ = window.update(cx, |shell, _, cx| {
                        shell.open_workspace_file(PathBuf::from("src/alpha.ts"), false, true, cx);
                    });
                    for _ in 0..20 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| !view.read(cx).tabs.tabs.is_empty())
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }

                    let (keyboard_splitter_ok, settings_theme_ok, escape_returned_editor) =
                        keyboard_summary;

                    // 4) Switching workspace cancels previous watcher cleanly.
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.tabs.tabs.clear();
                        shell.tabs.active = None;
                        shell.editors.clear();
                        shell.request_switch_workspace(
                            std::env::temp_dir().join("nexo-a022-switch"),
                            cx,
                        );
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| {
                                view.read(cx)
                                    .backend
                                    .as_ref()
                                    .is_some_and(|b| b.workspace_id() == WorkspaceId(100))
                                    || view.read(cx).workspace_display_name() == "ws-a22-beta"
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let switched_watch_canceled = watch_drops.load(Ordering::SeqCst) >= 1
                        && cx
                            .update(|cx| view.read(cx).workspace_display_name() == "ws-a22-beta")
                            .unwrap_or(false);

                    *outcome_capture.lock().unwrap() = Some(A022Summary {
                        kept_snapshot_on_err,
                        revalidated_missing,
                        keyboard_splitter_ok,
                        settings_theme_ok,
                        escape_returned_editor,
                        switched_watch_canceled,
                    });
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        assert_eq!(
            outcome.lock().unwrap().as_ref(),
            Some(&A022Summary {
                kept_snapshot_on_err: true,
                revalidated_missing: true,
                keyboard_splitter_ok: true,
                settings_theme_ok: true,
                escape_returned_editor: true,
                switched_watch_canceled: true,
            })
        );
    }

    #[test]
    fn gpui_path_completion_auto_trigger_drilldown_emmet_ime_formatter() {
        use crate::explorer::{SaveFailure, SaveOutcome, WorkspaceEntry};
        use gpui::{EntityInputHandler, Keystroke};
        use nexo_contracts::explorer::{PathContext, PathSuggestion};
        use nexo_contracts::{Edit, ServiceError, TextRange};

        struct PathCompleteBackend {
            id: WorkspaceId,
            inner: InMemoryWorkspaceBackend,
        }
        impl WorkspaceBackend for PathCompleteBackend {
            fn workspace_id(&self) -> WorkspaceId {
                self.id
            }
            fn workspace_name(&self) -> &str {
                self.inner.workspace_name()
            }
            fn entries(&self, relative: &Path) -> Result<Vec<WorkspaceEntry>, ServiceError> {
                self.inner.entries(relative)
            }
            fn read(&self, relative: &Path) -> Result<OpenedWorkspaceFile, ServiceError> {
                self.inner.read(relative)
            }
            fn save(
                &self,
                relative: &Path,
                expected_baseline: &str,
                text: String,
            ) -> Result<SaveOutcome, SaveFailure> {
                self.inner.save(relative, expected_baseline, text)
            }
            fn complete_path(
                &self,
                _document: &Path,
                prefix: &str,
                context: PathContext,
            ) -> Option<Vec<PathSuggestion>> {
                let candidates: Vec<(&str, bool)> = match context {
                    PathContext::TypeScriptImport => vec![
                        ("./views/", true),
                        ("./services/", true),
                        ("./app.config", false),
                        ("../shared/", true),
                        ("../shared/utils", false),
                    ],
                    PathContext::HtmlResource => {
                        vec![("./views/download.html", false), ("../assets/", true)]
                    }
                    PathContext::CssResource => vec![("../styles/theme.css", false)],
                    PathContext::JavaScriptImport => vec![("./index", false)],
                };
                if prefix == "./views/" {
                    return Some(vec![
                        PathSuggestion {
                            insert: "./views/download".to_string(),
                            is_directory: false,
                        },
                        PathSuggestion {
                            insert: "./views/about".to_string(),
                            is_directory: false,
                        },
                    ]);
                }
                if prefix == "../" {
                    return Some(vec![
                        PathSuggestion {
                            insert: "../shared/".to_string(),
                            is_directory: true,
                        },
                        PathSuggestion {
                            insert: "../shared/utils".to_string(),
                            is_directory: false,
                        },
                    ]);
                }
                let matched: Vec<PathSuggestion> = candidates
                    .into_iter()
                    .filter(|(p, _)| p.starts_with(prefix))
                    .map(|(p, is_dir)| PathSuggestion {
                        insert: p.to_string(),
                        is_directory: is_dir,
                    })
                    .collect();
                Some(matched)
            }
        }

        let inner = InMemoryWorkspaceBackend::empty("ws-a28");
        inner.insert_file("src/app/app.component.ts", "import { x } from '';\n");
        inner.insert_file("src/app/app.component.html", "ul>li*2");
        let backend = Arc::new(PathCompleteBackend {
            id: WorkspaceId(2801),
            inner,
        });

        #[derive(Debug, PartialEq, Eq)]
        struct A028Summary {
            dot_slash_opened: bool,
            filtered_to_views: bool,
            drilldown_inserted_file: bool,
            undo_reverted: bool,
            dotdot_slash_opened: bool,
            emmet_still_works: bool,
            ime_dismissed_popup: bool,
            stale_formatter_rev_rejected: bool,
        }
        let summary_slot: Arc<Mutex<Option<A028Summary>>> = Arc::new(Mutex::new(None));
        let summary_capture = Arc::clone(&summary_slot);

        Application::new()
            .with_assets(NexoAssets)
            .run(move |cx: &mut App| {
                bind_shell_keys(cx);
                let bounds = Bounds::centered(None, size(px(1280.0), px(780.0)), cx);
                let mut cfg = ShellLaunchConfig::production(ShellOptions::default());
                cfg.initial_backend = Some(backend.clone());

                let view_slot: Arc<Mutex<Option<Entity<NexoShellView>>>> =
                    Arc::new(Mutex::new(None));
                let view_capture = Arc::clone(&view_slot);
                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        move |window, cx| {
                            let view = cx.new(|cx| NexoShellView::new_with_config(cfg, window, cx));
                            *view_capture.lock().unwrap() = Some(view.clone());
                            view
                        },
                    )
                    .expect("open offscreen window");
                let view = view_slot.lock().unwrap().take().expect("view");
                let any_window: gpui::AnyWindowHandle = window.into();

                cx.spawn(async move |cx| {
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.open_workspace_file(
                            PathBuf::from("src/app/app.component.ts"),
                            false,
                            true,
                            cx,
                        );
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| view.read(cx).active_editor().is_some())
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }

                    // 1) Type `./` inside quotes -> auto-triggers Path IntelliSense off UI thread.
                    let ts_ed = cx
                        .update(|cx| view.read(cx).active_editor().unwrap().clone())
                        .unwrap();
                    let _ = window.update(cx, |_, window, cx| {
                        ts_ed.update(cx, |ed, cx| {
                            let pos = "import { x } from '".len();
                            ed.model.set_cursor_byte(pos, false);
                            ed.replace_text_in_range(None, "./", window, cx);
                        });
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| ts_ed.read(cx).path_completion.open)
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let dot_slash_opened = cx
                        .update(|cx| {
                            let pc = &ts_ed.read(cx).path_completion;
                            pc.open && pc.suggestions.len() >= 3
                        })
                        .unwrap_or(false);

                    // 2) Filter with `vi` -> narrows cleanly to `./views/`.
                    let _ = window.update(cx, |_, window, cx| {
                        ts_ed.update(cx, |ed, cx| {
                            ed.replace_text_in_range(None, "vi", window, cx);
                        });
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| ts_ed.read(cx).path_completion.prefix == "./vi")
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let filtered_to_views = cx
                        .update(|cx| {
                            let pc = &ts_ed.read(cx).path_completion;
                            pc.open
                                && pc.suggestions.len() == 1
                                && pc.suggestions[0].insert == "./views/"
                        })
                        .unwrap_or(false);

                    // 3) Accept folder `./views/` -> continues query into `./views/` -> Down + Enter inserts `./views/about`.
                    let _ = cx.update_window(any_window, |_, w, cx| {
                        w.focus(&ts_ed.read(cx).focus_handle);
                        let _ = w.draw(cx);
                        let _ = w.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx);
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| {
                                let pc = &ts_ed.read(cx).path_completion;
                                pc.open && pc.prefix == "./views/"
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let _ = cx.update_window(any_window, |_, w, cx| {
                        let _ = w.draw(cx);
                        let _ = w.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx);
                        let _ = w.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
                    });
                    let drilldown_inserted_file = cx
                        .update(|cx| {
                            ts_ed.read(cx).model.text() == "import { x } from './views/about';\n"
                        })
                        .unwrap_or(false);

                    let _ = cx.update_window(any_window, |_, w, cx| {
                        let _ = w.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx);
                    });
                    let undo_reverted = cx
                        .update(|cx| {
                            ts_ed.read(cx).model.text() == "import { x } from './views/';\n"
                        })
                        .unwrap_or(false);

                    // 4) Test `../` activation & Formatter revision invalidation & IME dismissal.
                    let _ = window.update(cx, |_, window, cx| {
                        ts_ed.update(cx, |ed, cx| {
                            ed.model = EditorModel::from_text("import { y } from '';\n");
                            ed.model.set_cursor_byte("import { y } from '".len(), false);
                            ed.replace_text_in_range(None, "../", window, cx);
                        });
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| ts_ed.read(cx).path_completion.prefix == "../")
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let dotdot_slash_opened = cx
                        .update(|cx| ts_ed.read(cx).path_completion.open)
                        .unwrap_or(false);

                    // Formatter edit advances revision -> stale path popup is rejected cleanly.
                    let stale_formatter_rev_rejected = cx
                        .update(|cx| {
                            ts_ed.update(cx, |ed, _| {
                                let stale_id = ed.path_identity();
                                let cur_rev = ed.model.revision();
                                let _ = ed.model.apply_format_edit(
                                    cur_rev,
                                    Edit {
                                        range: TextRange(0..0),
                                        replacement: "// fmt\n".to_string(),
                                    },
                                );
                                let now_id = ed.path_identity();
                                ed.path_completion
                                    .apply_selected_to_model(&mut ed.model, now_id)
                                    .is_err()
                                    && stale_id.revision != now_id.revision
                            })
                        })
                        .unwrap_or(false);

                    // IME composition suppresses popup cleanly.
                    let _ = window.update(cx, |_, window, cx| {
                        ts_ed.update(cx, |ed, cx| {
                            ed.model = EditorModel::from_text("import { y } from '';\n");
                            ed.model.set_cursor_byte("import { y } from '".len(), false);
                            ed.replace_and_mark_text_in_range(None, "./", None, window, cx);
                        });
                    });
                    let ime_dismissed_popup = cx
                        .update(|cx| {
                            let ed = ts_ed.read(cx);
                            !ed.path_completion.open && ed.model.has_active_ime()
                        })
                        .unwrap_or(false);

                    // 5) Emmet Tab continues working when path completion is not open.
                    let _ = window.update(cx, |shell, _, cx| {
                        shell.open_workspace_file(
                            PathBuf::from("src/app/app.component.html"),
                            false,
                            true,
                            cx,
                        );
                    });
                    for _ in 0..40 {
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                        if cx
                            .update(|cx| view.read(cx).tabs.tabs.len() == 2)
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                    let html_ed = cx
                        .update(|cx| view.read(cx).active_editor().unwrap().clone())
                        .unwrap();
                    let _ = cx.update_window(any_window, |_, w, cx| {
                        html_ed.update(cx, |ed, _| {
                            ed.model.set_cursor_byte("ul>li*2".len(), false);
                        });
                        w.focus(&html_ed.read(cx).focus_handle);
                        let _ = w.draw(cx);
                        let _ = w.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx);
                    });
                    let emmet_still_works = cx
                        .update(|cx| {
                            html_ed.read(cx).model.text()
                                == "<ul>\n    <li></li>\n    <li></li>\n</ul>"
                        })
                        .unwrap_or(false);

                    *summary_capture.lock().unwrap() = Some(A028Summary {
                        dot_slash_opened,
                        filtered_to_views,
                        drilldown_inserted_file,
                        undo_reverted,
                        dotdot_slash_opened,
                        emmet_still_works,
                        ime_dismissed_popup,
                        stale_formatter_rev_rejected,
                    });
                    cx.update(|cx| cx.quit()).ok();
                })
                .detach();
            });

        assert_eq!(
            summary_slot.lock().unwrap().as_ref(),
            Some(&A028Summary {
                dot_slash_opened: true,
                filtered_to_views: true,
                drilldown_inserted_file: true,
                undo_reverted: true,
                dotdot_slash_opened: true,
                emmet_still_works: true,
                ime_dismissed_popup: true,
                stale_formatter_rev_rejected: true,
            })
        );
    }
}
