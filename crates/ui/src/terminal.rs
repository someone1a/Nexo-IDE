//! Native GPUI terminal controller, bounded scrollback, selection, and ANSI theme palette (`A-030`).
//!
//! Consumes `nexo_contracts::terminal::TerminalService` without touching PTY or OS
//! process logic (`C-030` owns `nexo-terminal`). No background session is opened
//! until the user explicitly requests one.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

use nexo_contracts::terminal::{
    TerminalAttributes, TerminalCell, TerminalColor, TerminalCursor, TerminalError, TerminalEvent,
    TerminalFrame, TerminalId, TerminalInput, TerminalKey, TerminalModifiers, TerminalOpen,
    TerminalRow, TerminalService, TerminalShell, TerminalSize, TerminalState, TerminalViewport,
};

use crate::theme::{ColorToken, ThemeId, ThemeTokens};

pub const MAX_CACHED_HISTORY_ROWS: usize = 500;
pub const MAX_HISTORY_REQUEST_ROWS: u16 = 80;
pub const MAX_PASTE_CHUNK_BYTES: usize = 16 * 1024;
pub const MIN_TERMINAL_ROWS: u16 = 1;
pub const MAX_TERMINAL_ROWS: u16 = 120;
pub const MIN_TERMINAL_COLUMNS: u16 = 2;
pub const MAX_TERMINAL_COLUMNS: u16 = 240;
pub const DEFAULT_TERMINAL_SIZE: TerminalSize = TerminalSize {
    rows: 24,
    columns: 80,
};
pub const DEFAULT_TERMINAL_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_TERMINAL_LINE_HEIGHT: f32 = 20.0;
pub const DEFAULT_TERMINAL_CELL_WIDTH: f32 = 8.4;
const MAX_EVENTS_PER_POLL: usize = 64;
const SNAPSHOT_RESPONSE_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_FAST_RETRY_TIMEOUT: Duration = Duration::from_millis(1000);
const FAST_SNAPSHOT_RETRIES: u32 = 6;
const SLOW_RECOVERY_INTERVAL: Duration = Duration::from_secs(2);
const ACTIVE_PUMP_INTERVAL: Duration = Duration::from_millis(24);
const MAX_UNACKED_SNAPSHOTS: usize = 8;
const MAX_TRACKED_UNACKED_SNAPSHOTS: usize = 16;
const MAX_CONGESTION_PROBE_INTERVAL: Duration = Duration::from_secs(32);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TerminalCellPoint {
    pub row_id: u64,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalSelection {
    pub anchor: TerminalCellPoint,
    pub head: TerminalCellPoint,
}

impl TerminalSelection {
    pub fn normalized(&self) -> (TerminalCellPoint, TerminalCellPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalTabSummary {
    pub id: TerminalId,
    pub title: String,
    pub shell: TerminalShell,
    pub state: TerminalState,
    pub active: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CtrlCOutcome {
    Copied(String),
    SentInterrupt,
    NoOp,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedCellStyle {
    pub fg: u32,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SnapshotPhase {
    Idle,
    Scheduled { next_attempt_at: Option<Instant> },
    InFlight { request_id: u64, deadline: Instant },
}

#[derive(Clone, Copy, Debug)]
struct SnapshotSlot {
    phase: SnapshotPhase,
    latest_request_id: u64,
    attempts: u32,
    dirty_while_in_flight: bool,
}

impl Default for SnapshotSlot {
    fn default() -> Self {
        Self {
            phase: SnapshotPhase::Idle,
            latest_request_id: 0,
            attempts: 0,
            dirty_while_in_flight: false,
        }
    }
}

impl SnapshotSlot {
    fn is_active(&self) -> bool {
        !matches!(self.phase, SnapshotPhase::Idle) || self.dirty_while_in_flight
    }

    fn clear(&mut self) {
        self.phase = SnapshotPhase::Idle;
        self.latest_request_id = 0;
        self.attempts = 0;
        self.dirty_while_in_flight = false;
    }

    fn cancel_keep_id(&mut self) {
        self.phase = SnapshotPhase::Idle;
        self.attempts = 0;
        self.dirty_while_in_flight = false;
    }

    /// Marks work as needed immediately without duplicating an active InFlight request.
    fn request_now(&mut self) {
        self.attempts = 0;
        match self.phase {
            SnapshotPhase::Idle => {
                self.phase = SnapshotPhase::Scheduled {
                    next_attempt_at: None,
                };
            }
            SnapshotPhase::Scheduled { .. } => {
                self.phase = SnapshotPhase::Scheduled {
                    next_attempt_at: None,
                };
            }
            SnapshotPhase::InFlight { .. } => {
                self.dirty_while_in_flight = true;
            }
        }
    }

    fn ready_to_send(&self, now: Instant) -> bool {
        matches!(
            self.phase,
            SnapshotPhase::Scheduled { next_attempt_at } if next_attempt_at.is_none_or(|at| now >= at)
        )
    }

    fn mark_sent(&mut self, request_id: u64, now: Instant) {
        self.latest_request_id = request_id;
        self.dirty_while_in_flight = false;
        self.phase = SnapshotPhase::InFlight {
            request_id,
            deadline: now + fast_backoff_duration(self.attempts),
        };
    }

    fn schedule_retry_at(&mut self, now: Instant) {
        self.attempts = self.attempts.saturating_add(1);
        let delay = if self.attempts <= FAST_SNAPSHOT_RETRIES {
            fast_backoff_duration(self.attempts)
        } else {
            SLOW_RECOVERY_INTERVAL
        };
        self.phase = SnapshotPhase::Scheduled {
            next_attempt_at: Some(now + delay),
        };
    }

    fn expire_if_due(&mut self, now: Instant) {
        if let SnapshotPhase::InFlight { deadline, .. } = self.phase
            && now >= deadline
        {
            self.attempts = self.attempts.saturating_add(1);
            self.dirty_while_in_flight = false;
            let next_attempt_at = if self.attempts <= FAST_SNAPSHOT_RETRIES {
                None
            } else {
                Some(now + SLOW_RECOVERY_INTERVAL)
            };
            self.phase = SnapshotPhase::Scheduled { next_attempt_at };
        }
    }

    fn defer_due_to_congestion_until(&mut self, next_attempt_at: Instant) {
        self.phase = SnapshotPhase::Scheduled {
            next_attempt_at: Some(next_attempt_at),
        };
    }

    fn matches_in_flight(&self, request_id: u64) -> bool {
        matches!(
            self.phase,
            SnapshotPhase::InFlight { request_id: active_id, .. }
                if active_id == request_id && request_id == self.latest_request_id
        )
    }

    fn finish_response(&mut self, still_needs_more: bool) {
        self.attempts = 0;
        let dirty = std::mem::take(&mut self.dirty_while_in_flight);
        if dirty || still_needs_more {
            self.phase = SnapshotPhase::Scheduled {
                next_attempt_at: None,
            };
        } else {
            self.phase = SnapshotPhase::Idle;
        }
    }

    fn next_due(&self, now: Instant) -> Option<Duration> {
        match self.phase {
            SnapshotPhase::Idle => self.dirty_while_in_flight.then_some(ACTIVE_PUMP_INTERVAL),
            SnapshotPhase::Scheduled {
                next_attempt_at: None,
            } => Some(ACTIVE_PUMP_INTERVAL),
            SnapshotPhase::Scheduled {
                next_attempt_at: Some(at),
            } => Some(at.saturating_duration_since(now).max(ACTIVE_PUMP_INTERVAL)),
            SnapshotPhase::InFlight { deadline, .. } => Some(
                deadline
                    .saturating_duration_since(now)
                    .clamp(ACTIVE_PUMP_INTERVAL, MAX_FAST_RETRY_TIMEOUT),
            ),
        }
    }
}

#[derive(Clone, Debug)]
struct TerminalSession {
    id: TerminalId,
    shell: TerminalShell,
    title: String,
    state: TerminalState,
    requested_size: TerminalSize,
    screen: Option<TerminalFrame>,
    history: VecDeque<TerminalRow>,
    scroll_offset_rows: usize,
    selection: Option<TerminalSelection>,
    latest_known_revision: u64,
    last_applied_revision: u64,
    screen_slot: SnapshotSlot,
    history_slot: SnapshotSlot,
    unacked_snapshot_ids: VecDeque<u64>,
    congestion_probes: u32,
    next_congestion_probe_at: Option<Instant>,
    last_error: Option<TerminalError>,
}

impl TerminalSession {
    fn new(id: TerminalId, shell: TerminalShell, title: String, size: TerminalSize) -> Self {
        Self {
            id,
            shell,
            title,
            state: TerminalState::Opening,
            requested_size: size,
            screen: None,
            history: VecDeque::new(),
            scroll_offset_rows: 0,
            selection: None,
            latest_known_revision: 0,
            last_applied_revision: 0,
            screen_slot: SnapshotSlot::default(),
            history_slot: SnapshotSlot::default(),
            unacked_snapshot_ids: VecDeque::new(),
            congestion_probes: 0,
            next_congestion_probe_at: None,
            last_error: None,
        }
    }

    fn is_snapshot_throttled(&self) -> bool {
        self.unacked_snapshot_ids.len() >= MAX_UNACKED_SNAPSHOTS
    }

    fn can_send_snapshot(&self, now: Instant) -> bool {
        !self.is_snapshot_throttled() || self.next_congestion_probe_at.is_none_or(|at| now >= at)
    }

    fn congestion_defer_target(&mut self, now: Instant) -> Instant {
        let probes = self.congestion_probes;
        *self
            .next_congestion_probe_at
            .get_or_insert_with(|| now + congestion_probe_duration(probes))
    }

    fn record_enqueued_snapshot(&mut self, request_id: u64, now: Instant) {
        if self.unacked_snapshot_ids.len() >= MAX_TRACKED_UNACKED_SNAPSHOTS {
            self.unacked_snapshot_ids.pop_front();
        }
        self.unacked_snapshot_ids.push_back(request_id);
        if self.is_snapshot_throttled() {
            let delay = congestion_probe_duration(self.congestion_probes);
            self.congestion_probes = self.congestion_probes.saturating_add(1);
            self.next_congestion_probe_at = Some(now + delay);
        }
    }

    fn record_congestion_queue_full(&mut self, now: Instant) {
        if self.is_snapshot_throttled() {
            let delay = congestion_probe_duration(self.congestion_probes);
            self.congestion_probes = self.congestion_probes.saturating_add(1);
            self.next_congestion_probe_at = Some(now + delay);
        }
    }

    fn acknowledge_snapshot_up_to(&mut self, request_id: u64) -> bool {
        let was_throttled = self.is_snapshot_throttled();
        while let Some(&front) = self.unacked_snapshot_ids.front() {
            if front <= request_id {
                self.unacked_snapshot_ids.pop_front();
            } else {
                break;
            }
        }
        self.congestion_probes = 0;
        self.next_congestion_probe_at = None;
        was_throttled && !self.is_snapshot_throttled()
    }

    fn is_live(&self) -> bool {
        !matches!(self.state, TerminalState::Closed | TerminalState::Failed(_))
    }

    fn has_attendable_history(&self, is_active: bool) -> bool {
        is_active && self.history_slot.is_active() && self.missing_history_window().is_some()
    }

    fn needs_event_pump(&self, is_active: bool) -> bool {
        match self.state {
            TerminalState::Opening | TerminalState::Running | TerminalState::Closing => true,
            TerminalState::Exited { .. } => {
                self.screen_slot.is_active() || self.has_attendable_history(is_active)
            }
            TerminalState::Closed | TerminalState::Failed(_) => false,
        }
    }

    fn next_pump_delay(&self, now: Instant, is_active: bool) -> Option<Duration> {
        match self.state {
            TerminalState::Opening | TerminalState::Running | TerminalState::Closing => {
                Some(ACTIVE_PUMP_INTERVAL)
            }
            TerminalState::Exited { .. } => {
                let s = self.screen_slot.next_due(now);
                let h = if self.has_attendable_history(is_active) {
                    self.history_slot.next_due(now)
                } else {
                    None
                };
                match (s, h) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                }
            }
            TerminalState::Closed | TerminalState::Failed(_) => None,
        }
    }

    fn accepts_input(&self) -> bool {
        matches!(self.state, TerminalState::Opening | TerminalState::Running)
    }

    fn clear_pending_requests(&mut self) {
        self.screen_slot.clear();
        self.history_slot.clear();
    }

    fn clear_buffers(&mut self) {
        self.screen = None;
        self.history.clear();
        self.scroll_offset_rows = 0;
        self.selection = None;
        self.unacked_snapshot_ids.clear();
        self.congestion_probes = 0;
        self.next_congestion_probe_at = None;
        self.clear_pending_requests();
    }

    fn max_scroll_rows(&self) -> usize {
        let Some(screen) = self.screen.as_ref() else {
            return 0;
        };
        let Some(screen_base) = screen.rows.first().map(|row| row.id) else {
            return 0;
        };
        let Some(oldest) = screen.oldest_history_row else {
            return 0;
        };
        let total_history = screen_base.saturating_sub(oldest) as usize;
        total_history.min(MAX_CACHED_HISTORY_ROWS)
    }

    fn clamp_scroll(&mut self) {
        let max_scroll = self.max_scroll_rows();
        self.scroll_offset_rows = self.scroll_offset_rows.min(max_scroll);
    }

    fn collect_timeline_rows(&self) -> Vec<&TerminalRow> {
        let screen_rows = self
            .screen
            .as_ref()
            .map(|frame| frame.rows.as_slice())
            .unwrap_or(&[]);
        let mut rows = Vec::with_capacity(self.history.len() + screen_rows.len());
        rows.extend(self.history.iter());
        rows.extend(screen_rows.iter());
        rows
    }

    fn visible_slice(&self) -> (Vec<&TerminalRow>, Option<TerminalCursor>) {
        let Some(screen) = self.screen.as_ref() else {
            return (Vec::new(), None);
        };
        let page_len = screen.rows.len();
        if page_len == 0 {
            return (Vec::new(), None);
        }
        if self.scroll_offset_rows == 0 {
            return (screen.rows.iter().collect(), screen.cursor);
        }
        let timeline = self.collect_timeline_rows();
        if timeline.len() <= page_len {
            return (timeline, None);
        }
        let end = timeline.len().saturating_sub(self.scroll_offset_rows);
        let start = end.saturating_sub(page_len);
        let cursor = (end == timeline.len()).then_some(screen.cursor).flatten();
        (timeline[start..end].to_vec(), cursor)
    }

    fn missing_history_window(&self) -> Option<(u64, u16)> {
        if self.scroll_offset_rows == 0 {
            return None;
        }
        let screen = self.screen.as_ref()?;
        let screen_base = screen.rows.first()?.id;
        let oldest = screen.oldest_history_row?;
        let page_len = screen.rows.len() as u64;
        let desired_end = screen_base
            .saturating_add(page_len)
            .saturating_sub(self.scroll_offset_rows as u64);
        let desired_start = desired_end.saturating_sub(page_len).max(oldest);
        if desired_start >= screen_base {
            return None;
        }
        let needed_end = desired_end.min(screen_base);
        let mut first_missing: Option<u64> = None;
        let mut last_missing: Option<u64> = None;
        for id in desired_start..needed_end {
            if self
                .history
                .binary_search_by_key(&id, |row| row.id)
                .is_err()
            {
                first_missing.get_or_insert(id);
                last_missing = Some(id);
            }
        }
        let first = first_missing?;
        let last = last_missing?;
        let count = (last - first + 1).min(u64::from(MAX_HISTORY_REQUEST_ROWS)) as u16;
        Some((first, count))
    }

    fn prune_after_screen_update(&mut self, frame: &TerminalFrame) {
        let Some(screen_base) = frame.rows.first().map(|row| row.id) else {
            self.history.clear();
            self.selection = None;
            self.scroll_offset_rows = 0;
            return;
        };
        let Some(oldest) = frame.oldest_history_row else {
            self.history.clear();
            self.scroll_offset_rows = 0;
            if let Some(sel) = self.selection {
                let last_id = frame.rows.last().map_or(screen_base, |row| row.id);
                if sel.anchor.row_id < screen_base
                    || sel.head.row_id < screen_base
                    || sel.anchor.row_id > last_id
                    || sel.head.row_id > last_id
                {
                    self.selection = None;
                }
            }
            return;
        };
        while let Some(front) = self.history.front() {
            if front.id < oldest {
                self.history.pop_front();
            } else {
                break;
            }
        }
        while let Some(back) = self.history.back() {
            if back.id >= screen_base {
                self.history.pop_back();
            } else {
                break;
            }
        }
        while self.history.len() > MAX_CACHED_HISTORY_ROWS {
            self.history.pop_front();
        }
        self.clamp_scroll();
        if let Some(sel) = self.selection {
            let max_id = frame.rows.last().map_or(screen_base, |row| row.id);
            let min_id = oldest;
            if sel.anchor.row_id < min_id
                || sel.head.row_id < min_id
                || sel.anchor.row_id > max_id
                || sel.head.row_id > max_id
            {
                self.selection = None;
            }
        }
    }

    fn merge_history_frame(&mut self, frame: TerminalFrame) {
        if frame.rows.is_empty() {
            return;
        }
        let screen_base = self
            .screen
            .as_ref()
            .and_then(|screen| screen.rows.first().map(|row| row.id))
            .unwrap_or(u64::MAX);
        let oldest = self
            .screen
            .as_ref()
            .and_then(|screen| screen.oldest_history_row)
            .unwrap_or(0);
        let mut combined: Vec<TerminalRow> = self
            .history
            .drain(..)
            .chain(frame.rows)
            .filter(|row| row.id >= oldest && row.id < screen_base)
            .collect();
        combined.sort_by_key(|row| row.id);
        combined.dedup_by_key(|row| row.id);
        if combined.len() > MAX_CACHED_HISTORY_ROWS {
            let excess = combined.len() - MAX_CACHED_HISTORY_ROWS;
            combined.drain(..excess);
        }
        self.history = combined.into();
    }
}

/// Pure controller for the integrated terminal panel (`A-030`).
///
/// Never spawns a PTY on construction. Sessions are started explicitly via
/// `open_session`, bound to the accepted workspace directory, and drained on poll.
pub struct TerminalManager {
    service: Option<Arc<dyn TerminalService>>,
    events: Option<Receiver<TerminalEvent>>,
    events_disconnected: bool,
    working_directory: Option<PathBuf>,
    sessions: Vec<TerminalSession>,
    active_session: Option<TerminalId>,
    next_request_id: u64,
    session_counter: usize,
    preferred_shell: TerminalShell,
    viewport_size: TerminalSize,
    notice: Option<String>,
}

impl TerminalManager {
    pub fn new(
        service: Option<Arc<dyn TerminalService>>,
        working_directory: Option<PathBuf>,
    ) -> Self {
        let events = service.as_ref().and_then(|svc| svc.take_events());
        Self {
            service,
            events,
            events_disconnected: false,
            working_directory,
            sessions: Vec::new(),
            active_session: None,
            next_request_id: 1,
            session_counter: 0,
            preferred_shell: TerminalShell::PowerShell,
            viewport_size: DEFAULT_TERMINAL_SIZE,
            notice: None,
        }
    }

    pub fn set_working_directory(&mut self, working_directory: Option<PathBuf>) {
        self.working_directory = working_directory;
    }

    pub fn working_directory(&self) -> Option<&PathBuf> {
        self.working_directory.as_ref()
    }

    pub fn has_service(&self) -> bool {
        self.service.is_some()
    }

    pub fn preferred_shell(&self) -> TerminalShell {
        self.preferred_shell
    }

    pub fn set_preferred_shell(&mut self, shell: TerminalShell) {
        self.preferred_shell = shell;
    }

    pub fn viewport_size(&self) -> TerminalSize {
        self.viewport_size
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn has_live_sessions(&self) -> bool {
        self.sessions.iter().any(TerminalSession::is_live)
    }

    pub fn needs_event_pump(&self) -> bool {
        self.sessions.iter().any(|session| {
            if matches!(session.state, TerminalState::Exited { .. }) && self.events_disconnected {
                return false;
            }
            session.needs_event_pump(Some(session.id) == self.active_session)
        })
    }

    pub fn next_poll_delay(&self, now: Instant) -> Option<Duration> {
        self.sessions
            .iter()
            .filter_map(|session| {
                if matches!(session.state, TerminalState::Exited { .. }) && self.events_disconnected
                {
                    return None;
                }
                session.next_pump_delay(now, Some(session.id) == self.active_session)
            })
            .min()
    }

    pub fn active_session_id(&self) -> Option<TerminalId> {
        self.active_session
    }

    pub fn tabs(&self) -> Vec<TerminalTabSummary> {
        self.sessions
            .iter()
            .map(|session| TerminalTabSummary {
                id: session.id,
                title: session.title.clone(),
                shell: session.shell,
                state: session.state,
                active: Some(session.id) == self.active_session,
            })
            .collect()
    }

    pub fn active_session_state(&self) -> Option<TerminalState> {
        let id = self.active_session?;
        self.session(id).map(|session| session.state)
    }

    pub fn active_scroll_offset(&self) -> usize {
        self.active_session
            .and_then(|id| self.session(id))
            .map_or(0, |session| session.scroll_offset_rows)
    }

    pub fn active_max_scroll(&self) -> usize {
        self.active_session
            .and_then(|id| self.session(id))
            .map_or(0, TerminalSession::max_scroll_rows)
    }

    pub fn active_selection(&self) -> Option<TerminalSelection> {
        self.active_session
            .and_then(|id| self.session(id))
            .and_then(|session| session.selection)
    }

    /// Returns visible rows and optional cursor for rendering the active terminal.
    pub fn active_visible_rows(&self) -> (Vec<&TerminalRow>, Option<TerminalCursor>) {
        let Some(id) = self.active_session else {
            return (Vec::new(), None);
        };
        let Some(session) = self.session(id) else {
            return (Vec::new(), None);
        };
        session.visible_slice()
    }

    pub fn set_viewport_size(&mut self, size: TerminalSize) {
        let clamped = clamp_terminal_size(size);
        if self.viewport_size == clamped {
            return;
        }
        self.viewport_size = clamped;
        let Some(service) = self.service.clone() else {
            return;
        };
        for session in &mut self.sessions {
            if session.accepts_input() && session.requested_size != clamped {
                match service.resize(session.id, clamped) {
                    Ok(()) => {
                        session.requested_size = clamped;
                        session.screen_slot.request_now();
                        session.last_error = None;
                    }
                    Err(err) => {
                        session.last_error = Some(err);
                        self.notice = Some(describe_terminal_error(err).to_owned());
                    }
                }
            }
        }
    }

    pub fn open_default_session(&mut self) -> Result<TerminalId, TerminalError> {
        self.open_session(self.preferred_shell)
    }

    pub fn open_session(&mut self, shell: TerminalShell) -> Result<TerminalId, TerminalError> {
        let Some(service) = self.service.clone() else {
            self.notice = Some(describe_terminal_error(TerminalError::Unavailable).to_owned());
            return Err(TerminalError::Unavailable);
        };
        let Some(working_directory) = self.working_directory.clone() else {
            self.notice =
                Some(describe_terminal_error(TerminalError::InvalidWorkingDirectory).to_owned());
            return Err(TerminalError::InvalidWorkingDirectory);
        };
        if self.events.is_none() && !self.events_disconnected {
            self.events = service.take_events();
        }
        let size = clamp_terminal_size(self.viewport_size);
        let id = service
            .open(TerminalOpen {
                shell,
                working_directory: working_directory.clone(),
                size,
            })
            .inspect_err(|err| {
                self.notice = Some(describe_terminal_error(*err).to_owned());
            })?;

        self.preferred_shell = shell;
        self.session_counter += 1;
        let title = format!("{} {}", shell_label(shell), self.session_counter);
        let mut session = TerminalSession::new(id, shell, title, size);
        session.screen_slot.request_now();
        if let Some(prev_id) = self.active_session {
            self.suspend_inactive_tab(prev_id);
        }
        self.sessions.push(session);
        self.active_session = Some(id);
        self.notice = None;
        self.request_screen_snapshot_at(id, Instant::now());
        Ok(id)
    }

    pub fn select_session(&mut self, id: TerminalId) -> bool {
        self.select_session_at(id, Instant::now())
    }

    fn select_session_at(&mut self, id: TerminalId, now: Instant) -> bool {
        if !self.sessions.iter().any(|session| session.id == id) {
            return false;
        }
        let prev_active = self.active_session;
        if prev_active != Some(id) {
            if let Some(prev_id) = prev_active {
                self.suspend_inactive_tab(prev_id);
            }
            self.active_session = Some(id);
        }
        if let Some(session) = self.session(id)
            && session.accepts_input()
            && session.requested_size != self.viewport_size
        {
            let size = self.viewport_size;
            if let Some(service) = self.service.as_ref()
                && service.resize(id, size).is_ok()
                && let Some(session) = self.session_mut(id)
            {
                session.requested_size = size;
                session.screen_slot.request_now();
            }
        }
        self.reactivate_active_tab(id, now);
        true
    }

    pub fn close_session(&mut self, id: TerminalId) -> Result<(), TerminalError> {
        let Some(index) = self.sessions.iter().position(|session| session.id == id) else {
            return Ok(());
        };
        if let Some(service) = self.service.as_ref() {
            let _ = service.close(id);
        }
        let mut removed = self.sessions.remove(index);
        removed.clear_buffers();
        if self.active_session == Some(id) {
            self.active_session = if self.sessions.is_empty() {
                None
            } else {
                let next_idx = index.min(self.sessions.len() - 1);
                Some(self.sessions[next_idx].id)
            };
            if let Some(next_id) = self.active_session {
                self.reactivate_active_tab(next_id, Instant::now());
            }
        }
        Ok(())
    }

    pub fn shutdown(&mut self) {
        if let Some(service) = self.service.as_ref() {
            let _ = service.shutdown();
        }
        for session in &mut self.sessions {
            session.clear_buffers();
            session.state = TerminalState::Closed;
        }
        self.sessions.clear();
        self.active_session = None;
        self.events = None;
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), TerminalError> {
        if text.is_empty() {
            return Ok(());
        }
        let Some(id) = self.active_session else {
            return Err(TerminalError::InvalidSession);
        };
        self.reset_scroll_on_input(id);
        self.send_input_to(id, TerminalInput::Text(text.to_owned()))
    }

    pub fn send_key(
        &mut self,
        key: TerminalKey,
        modifiers: TerminalModifiers,
    ) -> Result<(), TerminalError> {
        let Some(id) = self.active_session else {
            return Err(TerminalError::InvalidSession);
        };
        self.reset_scroll_on_input(id);
        self.send_input_to(id, TerminalInput::Key { key, modifiers })
    }

    pub fn paste_text(&mut self, text: &str) -> Result<(), TerminalError> {
        if text.is_empty() {
            return Ok(());
        }
        let Some(id) = self.active_session else {
            return Err(TerminalError::InvalidSession);
        };
        self.reset_scroll_on_input(id);
        let mut start = 0usize;
        while start < text.len() {
            let mut end = (start + MAX_PASTE_CHUNK_BYTES).min(text.len());
            while end > start && !text.is_char_boundary(end) {
                end -= 1;
            }
            if end == start {
                end = text[start..]
                    .char_indices()
                    .nth(1)
                    .map_or(text.len(), |(offset, _)| start + offset);
            }
            self.send_input_to(id, TerminalInput::Paste(text[start..end].to_owned()))?;
            start = end;
        }
        Ok(())
    }

    pub fn handle_ctrl_c(&mut self) -> CtrlCOutcome {
        if let Some(selected) = self.selected_text() {
            self.clear_selection();
            return CtrlCOutcome::Copied(selected);
        }
        if self.active_session.is_none() {
            return CtrlCOutcome::NoOp;
        }
        let ctrl_c = TerminalModifiers {
            control: true,
            alt: false,
            shift: false,
        };
        if self.send_key(TerminalKey::Character('c'), ctrl_c).is_ok() {
            CtrlCOutcome::SentInterrupt
        } else {
            CtrlCOutcome::NoOp
        }
    }

    pub fn scroll_lines(&mut self, delta_lines: isize) {
        let Some(id) = self.active_session else {
            return;
        };
        let Some(session) = self.session_mut(id) else {
            return;
        };
        let max_scroll = session.max_scroll_rows();
        let next = if delta_lines >= 0 {
            session
                .scroll_offset_rows
                .saturating_add(delta_lines as usize)
                .min(max_scroll)
        } else {
            session
                .scroll_offset_rows
                .saturating_sub(delta_lines.unsigned_abs())
        };
        if next != session.scroll_offset_rows {
            session.scroll_offset_rows = next;
            if next == 0 {
                session.history_slot.cancel_keep_id();
            } else if session.missing_history_window().is_some() {
                session.history_slot.request_now();
                self.request_missing_history_at(id, Instant::now());
            }
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        if let Some(id) = self.active_session
            && let Some(session) = self.session_mut(id)
        {
            session.scroll_offset_rows = 0;
            session.history_slot.cancel_keep_id();
        }
    }

    pub fn begin_selection(&mut self, point: TerminalCellPoint, extend: bool) {
        let Some(id) = self.active_session else {
            return;
        };
        let Some(session) = self.session_mut(id) else {
            return;
        };
        if extend && let Some(mut existing) = session.selection {
            existing.head = point;
            session.selection = Some(existing);
        } else {
            session.selection = Some(TerminalSelection {
                anchor: point,
                head: point,
            });
        }
    }

    pub fn update_selection(&mut self, point: TerminalCellPoint) {
        let Some(id) = self.active_session else {
            return;
        };
        let Some(session) = self.session_mut(id) else {
            return;
        };
        if let Some(mut sel) = session.selection {
            sel.head = point;
            session.selection = Some(sel);
        }
    }

    pub fn clear_selection(&mut self) {
        if let Some(id) = self.active_session
            && let Some(session) = self.session_mut(id)
        {
            session.selection = None;
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let id = self.active_session?;
        let session = self.session(id)?;
        let sel = session.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.normalized();
        let timeline = session.collect_timeline_rows();
        let mut out = String::new();
        let mut any = false;
        let mut prev_wrapped = false;

        for row in timeline {
            if row.id < start.row_id || row.id > end.row_id {
                continue;
            }
            let row_start = if row.id == start.row_id { start.col } else { 0 };
            let row_end = if row.id == end.row_id {
                end.col
            } else {
                row.cells.len()
            };
            let slice = extract_row_selection(row, row_start, row_end);
            if any && !prev_wrapped {
                out.push('\n');
            }
            if row.id < end.row_id && !row.wraps_to_next {
                out.push_str(slice.trim_end_matches(' '));
            } else {
                out.push_str(&slice);
            }
            any = true;
            prev_wrapped = row.wraps_to_next;
        }

        if any && !out.is_empty() {
            Some(out)
        } else {
            None
        }
    }

    /// Drains bounded backend events, reconciles state, expires timed-out
    /// snapshot requests, and dispatches bounded retries without duplicating active
    /// requests. Returns `true` if UI state or frames changed.
    pub fn poll_and_refresh(&mut self) -> bool {
        self.poll_and_refresh_at(Instant::now())
    }

    /// Deterministic time-parameterized variant of `poll_and_refresh`.
    pub fn poll_and_refresh_at(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let mut pending_events = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = self.events.as_ref() {
            for _ in 0..MAX_EVENTS_PER_POLL {
                match rx.try_recv() {
                    Ok(ev) => pending_events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.events = None;
            self.events_disconnected = true;
        }

        for event in pending_events {
            if self.handle_event(event) {
                changed = true;
            }
        }

        if self.reconcile_states() {
            changed = true;
        }

        self.expire_pending_requests(now);

        let ids: Vec<TerminalId> = self.sessions.iter().map(|s| s.id).collect();
        for id in ids {
            self.request_screen_snapshot_at(id, now);
            if Some(id) == self.active_session {
                self.request_missing_history_at(id, now);
            }
        }

        changed
    }

    fn expire_pending_requests(&mut self, now: Instant) {
        for session in &mut self.sessions {
            if !session.is_live() {
                continue;
            }
            session.screen_slot.expire_if_due(now);
            session.history_slot.expire_if_due(now);
        }
    }

    fn handle_event(&mut self, event: TerminalEvent) -> bool {
        match event {
            TerminalEvent::StateChanged { id, state } => {
                let Some(session) = self.session_mut(id) else {
                    return false;
                };
                if session.state == state {
                    return false;
                }
                if let Some(err) = apply_state_transition(session, state) {
                    self.notice = Some(describe_terminal_error(err).to_owned());
                }
                true
            }
            TerminalEvent::FrameChanged { id, revision } => {
                let Some(session) = self.session_mut(id) else {
                    return false;
                };
                if !session.is_live() {
                    return false;
                }
                if revision > session.latest_known_revision {
                    session.latest_known_revision = revision;
                }
                if revision > session.last_applied_revision {
                    session.screen_slot.request_now();
                }
                false
            }
            TerminalEvent::Snapshot {
                id,
                request_id,
                frame,
            } => {
                let is_active = Some(id) == self.active_session;
                let Some(session) = self.session_mut(id) else {
                    return false;
                };
                if session.acknowledge_snapshot_up_to(request_id) {
                    if session.screen_slot.is_active()
                        && matches!(session.screen_slot.phase, SnapshotPhase::Scheduled { .. })
                    {
                        session.screen_slot.request_now();
                    }
                    if is_active
                        && session.missing_history_window().is_some()
                        && session.history_slot.is_active()
                        && matches!(session.history_slot.phase, SnapshotPhase::Scheduled { .. })
                    {
                        session.history_slot.request_now();
                    }
                }
                if !session.is_live() {
                    return false;
                }
                let matches_screen = session.screen_slot.matches_in_flight(request_id);
                let matches_history =
                    is_active && session.history_slot.matches_in_flight(request_id);
                if !matches_screen && !matches_history {
                    // Reject late responses for substituted, cancelled, inactive-history, idle, or unknown IDs.
                    return false;
                }
                if frame.revision < session.last_applied_revision {
                    if matches_history {
                        session.history_slot.finish_response(false);
                    } else {
                        let more = session.latest_known_revision > session.last_applied_revision;
                        session.screen_slot.finish_response(more);
                    }
                    return false;
                }
                session.last_applied_revision = frame.revision;
                session.latest_known_revision = session.latest_known_revision.max(frame.revision);

                if matches_history || frame.cursor.is_none() {
                    session.merge_history_frame(frame);
                    let more_history = session.missing_history_window().is_some();
                    session.history_slot.finish_response(more_history);
                } else {
                    let more_screen = session.latest_known_revision > session.last_applied_revision;
                    session.screen_slot.finish_response(more_screen);
                    session.prune_after_screen_update(&frame);
                    session.screen = Some(frame);
                }
                true
            }
        }
    }

    fn reconcile_states(&mut self) -> bool {
        let Some(service) = self.service.clone() else {
            return false;
        };
        let mut changed = false;
        for session in &mut self.sessions {
            if !matches!(
                session.state,
                TerminalState::Opening | TerminalState::Running | TerminalState::Closing
            ) {
                continue;
            }
            if let Ok(actual) = service.state(session.id)
                && actual != session.state
            {
                if let Some(err) = apply_state_transition(session, actual) {
                    self.notice = Some(describe_terminal_error(err).to_owned());
                }
                changed = true;
            }
        }
        changed
    }

    fn request_screen_snapshot_at(&mut self, id: TerminalId, now: Instant) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let (should_defer, can_request) = self.session(id).map_or((false, false), |session| {
            let live_screen = matches!(
                session.state,
                TerminalState::Opening | TerminalState::Running | TerminalState::Exited { .. }
            );
            let ready = live_screen && session.screen_slot.ready_to_send(now);
            let can_probe = session.can_send_snapshot(now);
            (ready && !can_probe, ready && can_probe)
        });
        if should_defer {
            if let Some(session) = self.session_mut(id) {
                let defer_until = session.congestion_defer_target(now);
                session
                    .screen_slot
                    .defer_due_to_congestion_until(defer_until);
            }
            return;
        }
        if !can_request {
            return;
        }
        let req_id = self.next_request_id;
        self.next_request_id += 1;
        match service.snapshot(id, TerminalViewport::Screen, req_id) {
            Ok(()) => {
                if let Some(session) = self.session_mut(id) {
                    session.record_enqueued_snapshot(req_id, now);
                    session.screen_slot.mark_sent(req_id, now);
                }
            }
            Err(TerminalError::QueueFull) => {
                if let Some(session) = self.session_mut(id) {
                    session.record_congestion_queue_full(now);
                    session.screen_slot.schedule_retry_at(now);
                }
            }
            Err(err) => {
                if let Some(session) = self.session_mut(id) {
                    session.last_error = Some(err);
                    session.screen_slot.cancel_keep_id();
                }
            }
        }
    }

    fn request_missing_history_at(&mut self, id: TerminalId, now: Instant) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let window = {
            let Some(session) = self.session_mut(id) else {
                return;
            };
            if !session.is_live() {
                return;
            }
            let Some(window) = session.missing_history_window() else {
                if !matches!(session.history_slot.phase, SnapshotPhase::Idle) {
                    session.history_slot.cancel_keep_id();
                }
                return;
            };
            if matches!(session.history_slot.phase, SnapshotPhase::Idle) {
                session.history_slot.request_now();
            }
            if !session.history_slot.ready_to_send(now) {
                return;
            }
            if !session.can_send_snapshot(now) {
                let defer_until = session.congestion_defer_target(now);
                session
                    .history_slot
                    .defer_due_to_congestion_until(defer_until);
                return;
            }
            window
        };
        let req_id = self.next_request_id;
        self.next_request_id += 1;
        match service.snapshot(
            id,
            TerminalViewport::History {
                first_row: window.0,
                row_count: window.1,
            },
            req_id,
        ) {
            Ok(()) => {
                if let Some(session) = self.session_mut(id) {
                    session.record_enqueued_snapshot(req_id, now);
                    session.history_slot.mark_sent(req_id, now);
                }
            }
            Err(TerminalError::QueueFull) => {
                if let Some(session) = self.session_mut(id) {
                    session.record_congestion_queue_full(now);
                    session.history_slot.schedule_retry_at(now);
                }
            }
            Err(err) => {
                if let Some(session) = self.session_mut(id) {
                    session.last_error = Some(err);
                    session.history_slot.cancel_keep_id();
                }
            }
        }
    }

    fn send_input_to(&mut self, id: TerminalId, input: TerminalInput) -> Result<(), TerminalError> {
        let Some(service) = self.service.as_ref() else {
            self.notice = Some(describe_terminal_error(TerminalError::Unavailable).to_owned());
            return Err(TerminalError::Unavailable);
        };
        let result = service.input(id, input);
        if let Err(err) = result {
            if let Some(session) = self.session_mut(id) {
                session.last_error = Some(err);
            }
            self.notice = Some(describe_terminal_error(err).to_owned());
        } else if let Some(session) = self.session_mut(id) {
            session.last_error = None;
            session.screen_slot.request_now();
        }
        result
    }

    fn reset_scroll_on_input(&mut self, id: TerminalId) {
        if let Some(session) = self.session_mut(id) {
            session.scroll_offset_rows = 0;
            session.history_slot.cancel_keep_id();
        }
    }

    fn suspend_inactive_tab(&mut self, id: TerminalId) {
        if let Some(session) = self.session_mut(id) {
            session.history_slot.cancel_keep_id();
        }
    }

    fn reactivate_active_tab(&mut self, id: TerminalId, now: Instant) {
        let should_request = self.session_mut(id).is_some_and(|session| {
            if session.is_live() && session.missing_history_window().is_some() {
                session.history_slot.request_now();
                true
            } else {
                false
            }
        });
        if should_request {
            self.request_missing_history_at(id, now);
        }
    }

    fn session(&self, id: TerminalId) -> Option<&TerminalSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    fn session_mut(&mut self, id: TerminalId) -> Option<&mut TerminalSession> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn apply_state_transition(
    session: &mut TerminalSession,
    next: TerminalState,
) -> Option<TerminalError> {
    session.state = next;
    match next {
        TerminalState::Running => {
            if session.screen.is_none()
                || session.latest_known_revision > session.last_applied_revision
            {
                session.screen_slot.request_now();
            }
            None
        }
        TerminalState::Exited { .. } => {
            // Request a final screen snapshot even if the last FrameChanged was dropped.
            session.screen_slot.request_now();
            None
        }
        TerminalState::Closed => {
            session.clear_buffers();
            None
        }
        TerminalState::Failed(err) => {
            session.clear_pending_requests();
            session.last_error = Some(err);
            Some(err)
        }
        TerminalState::Opening | TerminalState::Closing => None,
    }
}

pub fn clamp_terminal_size(size: TerminalSize) -> TerminalSize {
    TerminalSize {
        rows: size.rows.clamp(MIN_TERMINAL_ROWS, MAX_TERMINAL_ROWS),
        columns: size
            .columns
            .clamp(MIN_TERMINAL_COLUMNS, MAX_TERMINAL_COLUMNS),
    }
}

fn fast_backoff_duration(attempts: u32) -> Duration {
    let shift = attempts.min(2);
    let scaled = SNAPSHOT_RESPONSE_TIMEOUT.saturating_mul(1 << shift);
    scaled.min(MAX_FAST_RETRY_TIMEOUT)
}

fn congestion_probe_duration(probes: u32) -> Duration {
    let shift = probes.min(4);
    let scaled = SLOW_RECOVERY_INTERVAL.saturating_mul(1 << shift);
    scaled.min(MAX_CONGESTION_PROBE_INTERVAL)
}

pub fn shell_label(shell: TerminalShell) -> &'static str {
    match shell {
        TerminalShell::PowerShell => "PowerShell",
        TerminalShell::Cmd => "CMD",
        TerminalShell::Bash => "Bash",
        TerminalShell::Zsh => "Zsh",
    }
}

pub fn describe_terminal_error(err: TerminalError) -> &'static str {
    match err {
        TerminalError::Unavailable => "El servicio de terminal no está disponible.",
        TerminalError::UnsupportedPlatform => "Plataforma no soportada para este shell.",
        TerminalError::ShellNotFound => "No se encontró el ejecutable del shell seleccionado.",
        TerminalError::InvalidWorkingDirectory => {
            "El directorio inicial del workspace no es válido."
        }
        TerminalError::InvalidDimensions => "Dimensiones de terminal fuera de rango.",
        TerminalError::InvalidSession => "La sesión de terminal no existe o ya se cerró.",
        TerminalError::QueueFull => "Cola de terminal llena; reintenta en un instante.",
        TerminalError::LimitExceeded => {
            "Se alcanzó el límite de sesiones o tamaño de entrada de la terminal."
        }
        TerminalError::ProcessFailed => "Falló el proceso de terminal.",
    }
}

pub fn describe_terminal_state(state: TerminalState) -> String {
    match state {
        TerminalState::Opening => "Iniciando".into(),
        TerminalState::Running => "Activa".into(),
        TerminalState::Closing => "Cerrando".into(),
        TerminalState::Exited { code: Some(code) } => format!("Finalizada ({code})"),
        TerminalState::Exited { code: None } => "Finalizada".into(),
        TerminalState::Closed => "Cerrada".into(),
        TerminalState::Failed(_) => "Error".into(),
    }
}

/// Builds display text for a terminal row (skipping `width == 0` wide-char
/// continuations) along with column-to-UTF-8-byte offsets `0..=cells.len()`.
pub fn build_row_display(row: &TerminalRow) -> (String, Vec<usize>) {
    let mut text = String::with_capacity(row.cells.len());
    let mut col_to_byte = Vec::with_capacity(row.cells.len() + 1);
    for cell in &row.cells {
        col_to_byte.push(text.len());
        if cell.width == 0 {
            continue;
        }
        if cell.text.is_empty() {
            text.push(' ');
        } else {
            text.push_str(&cell.text);
        }
    }
    col_to_byte.push(text.len());
    (text, col_to_byte)
}

pub fn extract_row_selection(row: &TerminalRow, start_col: usize, end_col: usize) -> String {
    if row.cells.is_empty() || start_col >= end_col {
        return String::new();
    }
    let mut s = start_col.min(row.cells.len());
    let mut e = end_col.min(row.cells.len());
    if s < row.cells.len() && row.cells[s].width == 0 && s > 0 {
        s -= 1;
    }
    if e < row.cells.len() && row.cells[e].width == 0 {
        e += 1;
    }
    let mut out = String::new();
    for cell in &row.cells[s..e] {
        if cell.width == 0 {
            continue;
        }
        if cell.text.is_empty() {
            out.push(' ');
        } else {
            out.push_str(&cell.text);
        }
    }
    out
}

/// Resolves terminal cell colors and attributes for the active Nexo theme.
pub fn resolve_cell_style(
    cell: &TerminalCell,
    theme_id: ThemeId,
    tokens: &ThemeTokens,
) -> ResolvedCellStyle {
    let default_fg = tokens.fg_primary.0;
    let default_bg = tokens.bg_canvas.0;

    let mut fg = resolve_ansi_color(cell.foreground, true, theme_id, tokens, default_fg);
    let mut bg = match cell.background {
        TerminalColor::Default => None,
        other => Some(resolve_ansi_color(
            other, false, theme_id, tokens, default_bg,
        )),
    };

    if cell.attributes.inverse {
        let next_bg = fg;
        fg = bg.unwrap_or(default_bg);
        bg = Some(next_bg);
    }

    if cell.attributes.hidden {
        fg = bg.unwrap_or(default_bg);
    } else if cell.attributes.dim {
        fg = dim_rgba(fg);
    }

    ResolvedCellStyle {
        fg,
        bg,
        bold: cell.attributes.bold,
        italic: cell.attributes.italic,
        underline: cell.attributes.underline,
        strikeout: cell.attributes.strikeout,
    }
}

fn resolve_ansi_color(
    color: TerminalColor,
    is_fg: bool,
    theme_id: ThemeId,
    tokens: &ThemeTokens,
    default: u32,
) -> u32 {
    match color {
        TerminalColor::Default => default,
        TerminalColor::Rgb(r, g, b) => pack_rgb(r, g, b),
        TerminalColor::Indexed(index) => match index {
            0..=15 => ansi_16_palette(index, is_fg, theme_id, tokens),
            16..=231 => {
                let n = index - 16;
                let r = xterm_cube_channel(n / 36);
                let g = xterm_cube_channel((n % 36) / 6);
                let b = xterm_cube_channel(n % 6);
                pack_rgb(r, g, b)
            }
            232..=255 => {
                let gray = 8 + (index - 232) * 10;
                pack_rgb(gray, gray, gray)
            }
        },
    }
}

fn ansi_16_palette(index: u8, is_fg: bool, theme_id: ThemeId, tokens: &ThemeTokens) -> u32 {
    match theme_id {
        ThemeId::Obsidian => match index {
            0 => tokens.bg_subtle.0,
            1 => tokens.status_danger.0,
            2 => tokens.status_success.0,
            3 => tokens.status_warning.0,
            4 => tokens.accent_primary.0,
            5 => tokens.syntax_keyword.0,
            6 => tokens.status_info.0,
            7 => tokens.fg_secondary.0,
            8 => tokens.fg_muted.0,
            9 => brighten_rgba(tokens.status_danger.0, 28),
            10 => brighten_rgba(tokens.status_success.0, 28),
            11 => brighten_rgba(tokens.status_warning.0, 28),
            12 => brighten_rgba(tokens.accent_primary.0, 28),
            13 => brighten_rgba(tokens.syntax_keyword.0, 28),
            14 => brighten_rgba(tokens.status_info.0, 28),
            15 => tokens.fg_primary.0,
            _ => tokens.fg_primary.0,
        },
        ThemeId::Daylight => match index {
            0 => ColorToken(0x1F2328FF).0,
            1 => tokens.status_danger.0,
            2 => tokens.status_success.0,
            3 => tokens.status_warning.0,
            4 => tokens.accent_primary.0,
            5 => tokens.syntax_keyword.0,
            6 => tokens.status_info.0,
            7 => {
                if is_fg {
                    tokens.fg_secondary.0
                } else {
                    tokens.bg_subtle.0
                }
            }
            8 => tokens.fg_muted.0,
            9 => darken_rgba(tokens.status_danger.0, 18),
            10 => darken_rgba(tokens.status_success.0, 18),
            11 => darken_rgba(tokens.status_warning.0, 18),
            12 => tokens.accent_primary_hover.0,
            13 => darken_rgba(tokens.syntax_keyword.0, 18),
            14 => darken_rgba(tokens.status_info.0, 18),
            15 => {
                if is_fg {
                    tokens.fg_primary.0
                } else {
                    tokens.bg_canvas.0
                }
            }
            _ => tokens.fg_primary.0,
        },
        ThemeId::HighContrast => match index {
            0 => tokens.bg_canvas.0,
            1 => tokens.status_danger.0,
            2 => tokens.status_success.0,
            3 => tokens.status_warning.0,
            4 => tokens.accent_primary.0,
            5 => tokens.syntax_keyword.0,
            6 => tokens.status_info.0,
            7 => tokens.fg_secondary.0,
            8 => tokens.fg_muted.0,
            9 => ColorToken(0xFF8A80FF).0,
            10 => ColorToken(0x69F0AEFF).0,
            11 => ColorToken(0xFFE57FFF).0,
            12 => ColorToken(0x82B1FFFF).0,
            13 => ColorToken(0xEA80FCFF).0,
            14 => ColorToken(0x84FFFFFF).0,
            15 => ColorToken(0xFFFFFFFF).0,
            _ => tokens.fg_primary.0,
        },
    }
}

fn xterm_cube_channel(step: u8) -> u8 {
    if step == 0 { 0 } else { 55 + step * 40 }
}

fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    (u32::from(r) << 24) | (u32::from(g) << 16) | (u32::from(b) << 8) | 0xFF
}

fn dim_rgba(rgba: u32) -> u32 {
    let r = (((rgba >> 24) & 0xFF) * 7) / 10;
    let g = (((rgba >> 16) & 0xFF) * 7) / 10;
    let b = (((rgba >> 8) & 0xFF) * 7) / 10;
    pack_rgb(r as u8, g as u8, b as u8)
}

fn brighten_rgba(rgba: u32, delta: u8) -> u32 {
    let r = (((rgba >> 24) & 0xFF) as u8).saturating_add(delta);
    let g = (((rgba >> 16) & 0xFF) as u8).saturating_add(delta);
    let b = (((rgba >> 8) & 0xFF) as u8).saturating_add(delta);
    pack_rgb(r, g, b)
}

fn darken_rgba(rgba: u32, delta: u8) -> u32 {
    let r = (((rgba >> 24) & 0xFF) as u8).saturating_sub(delta);
    let g = (((rgba >> 16) & 0xFF) as u8).saturating_sub(delta);
    let b = (((rgba >> 8) & 0xFF) as u8).saturating_sub(delta);
    pack_rgb(r, g, b)
}

/// Checks whether a cell has non-default attributes or colors (helper for tests/render).
pub fn is_plain_cell(cell: &TerminalCell) -> bool {
    cell.foreground == TerminalColor::Default
        && cell.background == TerminalColor::Default
        && cell.attributes == TerminalAttributes::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use std::sync::{
        Mutex,
        mpsc::{self, SyncSender},
    };

    struct MockTerminalService {
        event_tx: SyncSender<TerminalEvent>,
        event_rx: Mutex<Option<Receiver<TerminalEvent>>>,
        opened: Mutex<Vec<TerminalOpen>>,
        inputs: Mutex<Vec<(TerminalId, TerminalInput)>>,
        resizes: Mutex<Vec<(TerminalId, TerminalSize)>>,
        snapshots: Mutex<Vec<(TerminalId, TerminalViewport, u64)>>,
        closed: Mutex<Vec<TerminalId>>,
        shutdown_calls: Mutex<usize>,
        states: Mutex<Vec<(TerminalId, TerminalState)>>,
        open_error: Mutex<Option<TerminalError>>,
        snapshot_error: Mutex<Option<TerminalError>>,
        next_id: Mutex<u64>,
    }

    impl MockTerminalService {
        fn new(channel_cap: usize) -> Arc<Self> {
            let (event_tx, event_rx) = mpsc::sync_channel(channel_cap);
            Arc::new(Self {
                event_tx,
                event_rx: Mutex::new(Some(event_rx)),
                opened: Mutex::new(Vec::new()),
                inputs: Mutex::new(Vec::new()),
                resizes: Mutex::new(Vec::new()),
                snapshots: Mutex::new(Vec::new()),
                closed: Mutex::new(Vec::new()),
                shutdown_calls: Mutex::new(0),
                states: Mutex::new(Vec::new()),
                open_error: Mutex::new(None),
                snapshot_error: Mutex::new(None),
                next_id: Mutex::new(1),
            })
        }

        fn push_event(&self, ev: TerminalEvent) {
            let _ = self.event_tx.try_send(ev);
        }

        fn set_state(&self, id: TerminalId, state: TerminalState) {
            let mut states = self.states.lock().unwrap();
            if let Some(entry) = states.iter_mut().find(|(sid, _)| *sid == id) {
                entry.1 = state;
            } else {
                states.push((id, state));
            }
        }
    }

    impl TerminalService for MockTerminalService {
        fn take_events(&self) -> Option<Receiver<TerminalEvent>> {
            self.event_rx.lock().unwrap().take()
        }

        fn open(&self, request: TerminalOpen) -> Result<TerminalId, TerminalError> {
            if let Some(err) = *self.open_error.lock().unwrap() {
                return Err(err);
            }
            self.opened.lock().unwrap().push(request);
            let mut next = self.next_id.lock().unwrap();
            let id = TerminalId(*next);
            *next += 1;
            self.set_state(id, TerminalState::Running);
            Ok(id)
        }

        fn input(&self, id: TerminalId, input: TerminalInput) -> Result<(), TerminalError> {
            self.inputs.lock().unwrap().push((id, input));
            Ok(())
        }

        fn resize(&self, id: TerminalId, size: TerminalSize) -> Result<(), TerminalError> {
            self.resizes.lock().unwrap().push((id, size));
            Ok(())
        }

        fn snapshot(
            &self,
            id: TerminalId,
            viewport: TerminalViewport,
            request_id: u64,
        ) -> Result<(), TerminalError> {
            if let Some(err) = *self.snapshot_error.lock().unwrap() {
                return Err(err);
            }
            self.snapshots
                .lock()
                .unwrap()
                .push((id, viewport, request_id));
            Ok(())
        }

        fn state(&self, id: TerminalId) -> Result<TerminalState, TerminalError> {
            self.states
                .lock()
                .unwrap()
                .iter()
                .find(|(sid, _)| *sid == id)
                .map(|(_, state)| *state)
                .ok_or(TerminalError::InvalidSession)
        }

        fn close(&self, id: TerminalId) -> Result<(), TerminalError> {
            self.closed.lock().unwrap().push(id);
            self.set_state(id, TerminalState::Closed);
            Ok(())
        }

        fn shutdown(&self) -> Result<(), TerminalError> {
            *self.shutdown_calls.lock().unwrap() += 1;
            Ok(())
        }
    }

    fn make_row(id: u64, text: &str, wraps_to_next: bool) -> TerminalRow {
        let mut cells = Vec::new();
        for ch in text.chars() {
            let wide = ch == '漢' || ch == '🚀';
            cells.push(TerminalCell {
                text: ch.to_string(),
                width: if wide { 2 } else { 1 },
                foreground: TerminalColor::Default,
                background: TerminalColor::Default,
                attributes: TerminalAttributes::default(),
            });
            if wide {
                cells.push(TerminalCell {
                    text: String::new(),
                    width: 0,
                    foreground: TerminalColor::Default,
                    background: TerminalColor::Default,
                    attributes: TerminalAttributes::default(),
                });
            }
        }
        TerminalRow {
            id,
            cells,
            wraps_to_next,
        }
    }

    #[test]
    fn never_opens_process_until_requested_and_supports_powershell_and_cmd_tabs() {
        let mock = MockTerminalService::new(16);
        let ws = PathBuf::from(r"C:\proyectos\nexo-angular");
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(ws.clone()));

        assert!(mock.opened.lock().unwrap().is_empty());
        assert_eq!(mgr.session_count(), 0);
        assert!(!mgr.has_live_sessions());

        let ps = mgr.open_session(TerminalShell::PowerShell).unwrap();
        let cmd = mgr.open_session(TerminalShell::Cmd).unwrap();
        assert_eq!(mgr.session_count(), 2);
        assert_eq!(mgr.active_session_id(), Some(cmd));
        let opened = mock.opened.lock().unwrap();
        assert_eq!(opened[0].shell, TerminalShell::PowerShell);
        assert_eq!(opened[0].working_directory, ws);
        assert_eq!(opened[1].shell, TerminalShell::Cmd);
        assert_eq!(opened[1].working_directory, ws);
        drop(opened);

        assert!(mgr.select_session(ps));
        assert_eq!(mgr.active_session_id(), Some(ps));

        mgr.close_session(ps).unwrap();
        assert_eq!(mgr.session_count(), 1);
        assert_eq!(mgr.active_session_id(), Some(cmd));
        assert_eq!(*mock.closed.lock().unwrap(), vec![ps]);

        mgr.shutdown();
        assert_eq!(mgr.session_count(), 0);
        assert_eq!(*mock.shutdown_calls.lock().unwrap(), 1);
    }

    #[test]
    fn selection_and_copy_respect_wide_cells_wrapping_and_smart_ctrl_c() {
        let mock = MockTerminalService::new(16);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        let id = mgr.open_session(TerminalShell::PowerShell).unwrap();

        // Without selection, Ctrl+C sends interrupt key to PTY.
        assert_eq!(mgr.handle_ctrl_c(), CtrlCOutcome::SentInterrupt);
        assert_eq!(
            mock.inputs.lock().unwrap().last(),
            Some(&(
                id,
                TerminalInput::Key {
                    key: TerminalKey::Character('c'),
                    modifiers: TerminalModifiers {
                        control: true,
                        alt: false,
                        shift: false,
                    },
                }
            ))
        );

        let req_id = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req_id,
            frame: TerminalFrame {
                revision: 2,
                size: DEFAULT_TERMINAL_SIZE,
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![
                    make_row(10, "漢abc   ", false),
                    make_row(11, "wrap1", true),
                    make_row(12, "wrap2", false),
                ],
            },
        });
        assert!(mgr.poll_and_refresh());

        // Start inside wide char continuation (col 1) -> snaps to include '漢'.
        mgr.begin_selection(TerminalCellPoint { row_id: 10, col: 1 }, false);
        mgr.update_selection(TerminalCellPoint { row_id: 12, col: 3 });

        assert_eq!(
            mgr.handle_ctrl_c(),
            CtrlCOutcome::Copied("漢abc\nwrap1wra".to_owned())
        );
        assert!(mgr.active_selection().is_none());
    }

    #[test]
    fn bounded_scrollback_fetches_history_evicts_stale_selection_and_discards_old_revisions() {
        let mock = MockTerminalService::new(32);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        let id = mgr.open_session(TerminalShell::Cmd).unwrap();
        let req1 = mock.snapshots.lock().unwrap().last().unwrap().2;

        // Revision 5 with history starting at row 1 and screen starting at row 51.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req1,
            frame: TerminalFrame {
                revision: 5,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(51, "live-1", false), make_row(52, "live-2", false)],
            },
        });
        assert!(mgr.poll_and_refresh());

        // Stale snapshot (older revision 3) must be discarded.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req1 + 1,
            frame: TerminalFrame {
                revision: 3,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "stale", false), make_row(2, "stale", false)],
            },
        });
        assert!(!mgr.poll_and_refresh());
        assert_eq!(mgr.active_visible_rows().0[0].id, 51);

        // Scroll up into history -> triggers bounded History request <= MAX_HISTORY_REQUEST_ROWS.
        mgr.scroll_lines(2);
        assert!(mgr.poll_and_refresh() || !mock.snapshots.lock().unwrap().is_empty());
        let hist_req = mock
            .snapshots
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|(_, vp, rid)| match vp {
                TerminalViewport::History {
                    first_row,
                    row_count,
                } => Some((*rid, *first_row, *row_count)),
                TerminalViewport::Screen => None,
            })
            .expect("history snapshot requested");
        assert!(hist_req.2 <= MAX_HISTORY_REQUEST_ROWS);

        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: hist_req.0,
            frame: TerminalFrame {
                revision: 5,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![
                    make_row(49, "hist-49", false),
                    make_row(50, "hist-50", false),
                ],
            },
        });
        assert!(mgr.poll_and_refresh());
        let (vis, cursor) = mgr.active_visible_rows();
        assert!(cursor.is_none());
        assert_eq!(vis.iter().map(|r| r.id).collect::<Vec<_>>(), vec![49, 50]);

        // Select row 49, then advance oldest_history_row past 49 -> selection evicted cleanly.
        mgr.begin_selection(TerminalCellPoint { row_id: 49, col: 0 }, false);
        mgr.update_selection(TerminalCellPoint { row_id: 49, col: 4 });
        assert!(mgr.active_selection().is_some());

        mock.push_event(TerminalEvent::FrameChanged { id, revision: 8 });
        mgr.poll_and_refresh();
        let req2 = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req2,
            frame: TerminalFrame {
                revision: 8,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(50),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(51, "live-1", false), make_row(52, "live-2", false)],
            },
        });
        assert!(mgr.poll_and_refresh());
        assert!(mgr.active_selection().is_none());

        // Sending input snaps scrollback back to live prompt.
        mgr.send_text("echo ok").unwrap();
        assert_eq!(mgr.active_scroll_offset(), 0);
    }

    #[test]
    fn resize_coalesces_bounds_and_paste_chunks_large_utf8() {
        let mock = MockTerminalService::new(16);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        mgr.set_viewport_size(TerminalSize {
            rows: 300,
            columns: 1,
        });
        assert_eq!(
            mgr.viewport_size(),
            TerminalSize {
                rows: MAX_TERMINAL_ROWS,
                columns: MIN_TERMINAL_COLUMNS,
            }
        );

        let _id = mgr.open_session(TerminalShell::PowerShell).unwrap();
        // Repeating the exact same viewport size does not emit duplicate resize commands.
        mgr.set_viewport_size(TerminalSize {
            rows: MAX_TERMINAL_ROWS,
            columns: MIN_TERMINAL_COLUMNS,
        });
        assert!(mock.resizes.lock().unwrap().is_empty());

        mgr.set_viewport_size(TerminalSize {
            rows: 30,
            columns: 100,
        });
        assert_eq!(mock.resizes.lock().unwrap().len(), 1);

        let large_unicode = "á".repeat(MAX_PASTE_CHUNK_BYTES);
        mgr.paste_text(&large_unicode).unwrap();
        let inputs = mock.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        for (_, item) in inputs.iter() {
            let TerminalInput::Paste(chunk) = item else {
                panic!("expected paste");
            };
            assert!(chunk.len() <= MAX_PASTE_CHUNK_BYTES);
        }
    }

    #[test]
    fn resolves_ansi_colors_across_all_three_themes_and_attributes() {
        for theme_id in ThemeId::ALL {
            let theme = Theme::builtin(theme_id);
            let styled = resolve_cell_style(
                &TerminalCell {
                    text: "A".into(),
                    width: 1,
                    foreground: TerminalColor::Indexed(2),
                    background: TerminalColor::Rgb(10, 20, 30),
                    attributes: TerminalAttributes {
                        bold: true,
                        dim: false,
                        italic: true,
                        underline: true,
                        inverse: true,
                        hidden: false,
                        strikeout: true,
                    },
                },
                theme_id,
                &theme.tokens,
            );
            assert_eq!(styled.fg, pack_rgb(10, 20, 30));
            assert!(styled.bg.is_some());
            assert!(styled.bold && styled.italic && styled.underline && styled.strikeout);
        }
    }

    #[test]
    fn handles_error_states_bounded_overflow_and_exited_output_retention() {
        let no_dir_mock = MockTerminalService::new(1);
        let mut no_dir_mgr = TerminalManager::new(Some(no_dir_mock), None);
        assert_eq!(
            no_dir_mgr.open_session(TerminalShell::PowerShell),
            Err(TerminalError::InvalidWorkingDirectory)
        );
        assert!(no_dir_mgr.notice().is_some());

        // Channel capacity = 1 forces dropped FrameChanged / StateChanged notifications.
        let mock = MockTerminalService::new(1);
        *mock.open_error.lock().unwrap() = Some(TerminalError::ShellNotFound);
        let mut err_mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        assert_eq!(
            err_mgr.open_session(TerminalShell::Cmd),
            Err(TerminalError::ShellNotFound)
        );
        assert!(err_mgr.notice().is_some());
        err_mgr.clear_notice();
        assert!(err_mgr.notice().is_none());

        *mock.open_error.lock().unwrap() = None;
        let id = err_mgr.open_session(TerminalShell::PowerShell).unwrap();
        let req = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req,
            frame: TerminalFrame {
                revision: 2,
                size: DEFAULT_TERMINAL_SIZE,
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "ng build ok", false)],
            },
        });
        assert!(err_mgr.poll_and_refresh());

        // Saturate bounded event channel and update authoritative state in service.
        mock.push_event(TerminalEvent::FrameChanged { id, revision: 9 });
        mock.set_state(id, TerminalState::Exited { code: Some(0) });
        assert!(err_mgr.poll_and_refresh());
        assert_eq!(
            err_mgr.active_session_state(),
            Some(TerminalState::Exited { code: Some(0) })
        );
        // Output remains readable after Exited until explicit close.
        assert_eq!(err_mgr.active_visible_rows().0.len(), 1);
        err_mgr.close_session(id).unwrap();
        assert_eq!(err_mgr.session_count(), 0);
    }

    #[test]
    fn recovers_lost_screen_snapshot_after_backpressure_and_rejects_substituted_reply() {
        let mock = MockTerminalService::new(8);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        let id = mgr.open_session(TerminalShell::PowerShell).unwrap();
        let t0 = Instant::now();

        // First screen request was accepted (`Ok(())`), but its Snapshot event was omitted
        // due to bounded channel saturation. Reconcile initial Opening -> Running state.
        let req1 = mock.snapshots.lock().unwrap()[0].2;
        assert!(mgr.poll_and_refresh_at(t0));
        assert_eq!(mock.snapshots.lock().unwrap().len(), 1);

        // FrameChanged arrives while req1 is still within timeout: must NOT send a duplicate.
        mock.push_event(TerminalEvent::FrameChanged { id, revision: 2 });
        assert!(!mgr.poll_and_refresh_at(t0 + Duration::from_millis(50)));
        assert_eq!(mock.snapshots.lock().unwrap().len(), 1);

        // Advance past deadline without any user input -> automatic bounded retry req2.
        assert!(
            !mgr.poll_and_refresh_at(t0 + SNAPSHOT_RESPONSE_TIMEOUT + Duration::from_millis(5))
        );
        let snaps = mock.snapshots.lock().unwrap().clone();
        assert_eq!(snaps.len(), 2);
        let req2 = snaps[1].2;
        assert_ne!(req2, req1);

        // Late response for substituted req1 must be rejected even if revision >= last_applied.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req1,
            frame: TerminalFrame {
                revision: 2,
                size: DEFAULT_TERMINAL_SIZE,
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "late-substituted", false)],
            },
        });
        assert!(
            !mgr.poll_and_refresh_at(t0 + SNAPSHOT_RESPONSE_TIMEOUT + Duration::from_millis(10))
        );
        assert!(mgr.active_visible_rows().0.is_empty());

        // Response for current req2 succeeds and populates the screen.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req2,
            frame: TerminalFrame {
                revision: 3,
                size: DEFAULT_TERMINAL_SIZE,
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "recovered-screen", false)],
            },
        });
        assert!(
            mgr.poll_and_refresh_at(t0 + SNAPSHOT_RESPONSE_TIMEOUT + Duration::from_millis(15))
        );
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 16),
            "recovered-screen"
        );
    }

    #[test]
    fn recovers_lost_history_snapshot_bounds_retries_and_cancels_on_close() {
        let mock = MockTerminalService::new(16);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        let id = mgr.open_session(TerminalShell::Cmd).unwrap();
        let req1 = mock.snapshots.lock().unwrap()[0].2;

        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req1,
            frame: TerminalFrame {
                revision: 4,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(51, "live-1", false), make_row(52, "live-2", false)],
            },
        });
        assert!(mgr.poll_and_refresh());

        // Scroll up triggers History request h1 whose response is lost.
        mgr.scroll_lines(2);
        let t0 = Instant::now();
        let hist1 = mock.snapshots.lock().unwrap().last().unwrap().2;
        assert!(!mgr.poll_and_refresh_at(t0 + Duration::from_millis(50)));
        assert_eq!(mock.snapshots.lock().unwrap().len(), 2);

        // Timeout expires -> automatic retry hist2 without user input.
        mgr.poll_and_refresh_at(t0 + SNAPSHOT_RESPONSE_TIMEOUT + Duration::from_millis(10));
        let hist2 = mock.snapshots.lock().unwrap().last().unwrap().2;
        assert_eq!(mock.snapshots.lock().unwrap().len(), 3);
        assert_ne!(hist2, hist1);

        // Late reply for substituted hist1 is rejected.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: hist1,
            frame: TerminalFrame {
                revision: 4,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![
                    make_row(49, "stale-hist", false),
                    make_row(50, "stale-hist", false),
                ],
            },
        });
        assert!(
            !mgr.poll_and_refresh_at(t0 + SNAPSHOT_RESPONSE_TIMEOUT + Duration::from_millis(20))
        );

        // Valid reply for hist2 restores history rows.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: hist2,
            frame: TerminalFrame {
                revision: 4,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![
                    make_row(49, "hist-49", false),
                    make_row(50, "hist-50", false),
                ],
            },
        });
        assert!(
            mgr.poll_and_refresh_at(t0 + SNAPSHOT_RESPONSE_TIMEOUT + Duration::from_millis(25))
        );
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 7),
            "hist-49"
        );

        // Bounded retries enter 2-second low-frequency recovery without abandoning,
        // and recover automatically once backpressure clears with zero user input.
        mock.snapshots.lock().unwrap().clear();
        mock.push_event(TerminalEvent::FrameChanged { id, revision: 10 });
        let mut t = t0 + Duration::from_secs(2);
        mgr.poll_and_refresh_at(t);
        assert_eq!(mock.snapshots.lock().unwrap().len(), 1);
        for _ in 0..FAST_SNAPSHOT_RETRIES {
            t += MAX_FAST_RETRY_TIMEOUT + Duration::from_millis(10);
            mgr.poll_and_refresh_at(t);
        }
        assert_eq!(
            mock.snapshots.lock().unwrap().len(),
            1 + FAST_SNAPSHOT_RETRIES as usize
        );
        // After fast retries, expires into low-frequency 2s recovery: no request before 2s.
        t += MAX_FAST_RETRY_TIMEOUT + Duration::from_millis(10);
        mgr.poll_and_refresh_at(t);
        assert_eq!(
            mock.snapshots.lock().unwrap().len(),
            1 + FAST_SNAPSHOT_RETRIES as usize
        );
        assert!(mgr.needs_event_pump());

        // Advance past 2s low-frequency interval -> sends one slow recovery request and recovers.
        t += SLOW_RECOVERY_INTERVAL;
        mgr.poll_and_refresh_at(t);
        assert_eq!(
            mock.snapshots.lock().unwrap().len(),
            2 + FAST_SNAPSHOT_RETRIES as usize
        );
        let recovered_req = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: recovered_req,
            frame: TerminalFrame {
                revision: 10,
                size: TerminalSize {
                    rows: 2,
                    columns: 20,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![
                    make_row(51, "after-slow-recovery", false),
                    make_row(52, "live-2", false),
                ],
            },
        });
        assert!(mgr.poll_and_refresh_at(t + Duration::from_millis(10)));
        mgr.scroll_to_bottom();
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 19),
            "after-slow-recovery"
        );

        // Closing during scheduled recovery cancels pending retries and rejects late replies.
        *mock.snapshot_error.lock().unwrap() = Some(TerminalError::QueueFull);
        mock.push_event(TerminalEvent::FrameChanged { id, revision: 11 });
        mgr.poll_and_refresh_at(t + Duration::from_millis(20));
        assert!(mgr.needs_event_pump());
        *mock.snapshot_error.lock().unwrap() = None;
        mgr.close_session(id).unwrap();
        assert!(!mgr.needs_event_pump());
        let before_close_snaps = mock.snapshots.lock().unwrap().len();
        assert!(!mgr.poll_and_refresh_at(t + Duration::from_secs(5)));
        assert_eq!(mock.snapshots.lock().unwrap().len(), before_close_snaps);
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: recovered_req,
            frame: TerminalFrame {
                revision: 11,
                size: DEFAULT_TERMINAL_SIZE,
                oldest_history_row: None,
                cursor: None,
                rows: vec![make_row(1, "after-close", false)],
            },
        });
        assert!(!mgr.poll_and_refresh());
        assert_eq!(mgr.session_count(), 0);
    }

    #[test]
    fn exited_session_recovers_final_screen_without_frame_changed_and_retries_history_queue_full() {
        let mock = MockTerminalService::new(8);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from(r"C:\ws")));
        let id = mgr.open_session(TerminalShell::PowerShell).unwrap();
        let req1 = mock.snapshots.lock().unwrap()[0].2;

        // Initial populated screen at revision 3.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: req1,
            frame: TerminalFrame {
                revision: 3,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![
                    make_row(51, "running", false),
                    make_row(52, "prompt>", false),
                ],
            },
        });
        assert!(mgr.poll_and_refresh());

        // Process exits and last FrameChanged (revision 4) was lost.
        mock.snapshots.lock().unwrap().clear();
        mock.set_state(id, TerminalState::Exited { code: Some(0) });
        mock.push_event(TerminalEvent::StateChanged {
            id,
            state: TerminalState::Exited { code: Some(0) },
        });
        let t0 = Instant::now();
        assert!(mgr.poll_and_refresh_at(t0));
        // Must unconditionally request final screen snapshot and keep pump active.
        assert_eq!(mock.snapshots.lock().unwrap().len(), 1);
        assert!(mgr.needs_event_pump());

        let exit_req = mock.snapshots.lock().unwrap()[0].2;
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: exit_req,
            frame: TerminalFrame {
                revision: 4,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: false,
                }),
                rows: vec![
                    make_row(51, "final-exit-output", false),
                    make_row(52, "done", false),
                ],
            },
        });
        assert!(mgr.poll_and_refresh_at(t0 + Duration::from_millis(10)));
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 17),
            "final-exit-output"
        );
        // Once Exited screen is resolved with no pending history, pump stops cleanly.
        assert!(!mgr.needs_event_pump());

        // Now user scrolls up after Exited while backend returns QueueFull for history.
        *mock.snapshot_error.lock().unwrap() = Some(TerminalError::QueueFull);
        mgr.scroll_lines(2);
        assert!(mgr.needs_event_pump());
        assert!(
            mgr.next_poll_delay(t0 + Duration::from_millis(20))
                .is_some()
        );

        // Exceed fast retries while QueueFull persists, then clear QueueFull -> recovers without input.
        let mut t = t0 + Duration::from_millis(20);
        for _ in 0..=FAST_SNAPSHOT_RETRIES {
            t += MAX_FAST_RETRY_TIMEOUT + Duration::from_millis(10);
            mgr.poll_and_refresh_at(t);
            assert!(mgr.needs_event_pump());
        }
        *mock.snapshot_error.lock().unwrap() = None;
        mock.snapshots.lock().unwrap().clear();
        t += SLOW_RECOVERY_INTERVAL;
        mgr.poll_and_refresh_at(t);
        assert_eq!(mock.snapshots.lock().unwrap().len(), 1);
        let hist_req = mock.snapshots.lock().unwrap()[0].2;

        // Out-of-order stale frame while history in flight is rejected, then valid reply settles pump.
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: hist_req,
            frame: TerminalFrame {
                revision: 2,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![make_row(49, "too-old", false)],
            },
        });
        assert!(!mgr.poll_and_refresh_at(t + Duration::from_millis(5)));
        // Needs another history request after rejecting rev 2 -> request_missing_history_at fires.
        let hist_req2 = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id,
            request_id: hist_req2,
            frame: TerminalFrame {
                revision: 4,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![
                    make_row(49, "exited-hist-49", false),
                    make_row(50, "exited-hist-50", false),
                ],
            },
        });
        assert!(mgr.poll_and_refresh_at(t + Duration::from_millis(10)));
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 14),
            "exited-hist-49"
        );
        // History and final screen both settled -> pump stops completely.
        assert!(!mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t + Duration::from_millis(15)).is_none());
    }

    #[test]
    fn exited_pending_history_stops_pump_on_tab_switch_and_recovers_on_return() {
        let mock = MockTerminalService::new(32);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from("C:\\repo")));
        mgr.set_viewport_size(TerminalSize {
            rows: 2,
            columns: 30,
        });

        let tab1 = mgr.open_session(TerminalShell::PowerShell).unwrap();
        let mut t = Instant::now();
        let req1 = mock.snapshots.lock().unwrap()[0].2;
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: req1,
            frame: TerminalFrame {
                revision: 5,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![
                    make_row(99, "tab1-screen-99", false),
                    make_row(100, "tab1-final-exit", false),
                ],
            },
        });
        mock.push_event(TerminalEvent::StateChanged {
            id: tab1,
            state: TerminalState::Exited { code: Some(0) },
        });
        t += Duration::from_millis(10);
        assert!(mgr.poll_and_refresh_at(t));
        // Exited transition triggers a final screen verification snapshot; deliver it so screen_slot settles.
        let final_screen_req = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: final_screen_req,
            frame: TerminalFrame {
                revision: 5,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![
                    make_row(99, "tab1-screen-99", false),
                    make_row(100, "tab1-final-exit", false),
                ],
            },
        });
        t += Duration::from_millis(5);
        assert!(mgr.poll_and_refresh_at(t));
        assert!(!mgr.needs_event_pump());

        // Scroll up on Exited tab1, fetch partial history (rows 97..=98), then hit QueueFull
        // on the remaining missing window so history_slot is actively retrying (Scheduled).
        mgr.scroll_lines(50);
        let partial_req = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: partial_req,
            frame: TerminalFrame {
                revision: 5,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![
                    make_row(97, "tab1-hist-97", false),
                    make_row(98, "tab1-hist-98", false),
                ],
            },
        });
        *mock.snapshot_error.lock().unwrap() = Some(TerminalError::QueueFull);
        t += Duration::from_millis(10);
        assert!(mgr.poll_and_refresh_at(t));
        // Now missing rows 49..=96 hit QueueFull -> history_slot is Scheduled, pump active.
        assert!(mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t).is_some());

        // Also test switching while an InFlight history request is pending.
        *mock.snapshot_error.lock().unwrap() = None;
        mock.snapshots.lock().unwrap().clear();
        t += MAX_FAST_RETRY_TIMEOUT;
        mgr.poll_and_refresh_at(t);
        let in_flight_stale_req = mock.snapshots.lock().unwrap().last().unwrap().2;

        // Open tab2 and drive it cleanly to Exited with settled screen (no attendable work).
        let tab2 = mgr.open_session(TerminalShell::Cmd).unwrap();
        let tab2_req = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id: tab2,
            request_id: tab2_req,
            frame: TerminalFrame {
                revision: 2,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "tab2-exit", false), make_row(2, "", false)],
            },
        });
        mock.push_event(TerminalEvent::StateChanged {
            id: tab2,
            state: TerminalState::Exited { code: Some(0) },
        });
        t += Duration::from_millis(10);
        assert!(mgr.poll_and_refresh_at(t));

        // Tab2 exited: deliver its final screen verification snapshot too.
        let tab2_final_req = mock.snapshots.lock().unwrap().last().unwrap().2;
        mock.push_event(TerminalEvent::Snapshot {
            id: tab2,
            request_id: tab2_final_req,
            frame: TerminalFrame {
                revision: 2,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "tab2-exit", false), make_row(2, "", false)],
            },
        });
        t += Duration::from_millis(5);
        assert!(mgr.poll_and_refresh_at(t));

        // Tab1 is Exited and inactive: its pending history is suspended and MUST NOT keep the pump alive.
        assert!(!mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t).is_none());

        // Late history reply for inactive tab1 must be ignored and must not corrupt cached history.
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: in_flight_stale_req,
            frame: TerminalFrame {
                revision: 6,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![make_row(49, "stale-inactive-hist", false)],
            },
        });
        assert!(!mgr.poll_and_refresh_at(t + Duration::from_millis(10)));
        assert!(!mgr.needs_event_pump());

        // Switch back to tab1: final screen, cached partial history, and scroll offset are preserved,
        // and history recovery automatically reactivates.
        mock.snapshots.lock().unwrap().clear();
        assert!(mgr.select_session_at(tab1, t));
        assert_eq!(mgr.session(tab1).map(|s| s.scroll_offset_rows), Some(50));
        assert!(mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t + Duration::from_millis(10)).is_some());
        let reactivated_req = mock.snapshots.lock().unwrap().last().unwrap().2;
        assert_ne!(reactivated_req, in_flight_stale_req);

        // Even if in_flight_stale_req arrives AFTER returning to tab1, it is still rejected.
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: in_flight_stale_req,
            frame: TerminalFrame {
                revision: 6,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![make_row(49, "stale-inactive-hist", false)],
            },
        });
        assert!(!mgr.poll_and_refresh_at(t + Duration::from_millis(15)));

        // Deliver valid reactivated history response (covering 49..=96) and verify everything settles.
        let remaining_rows: Vec<TerminalRow> = (49..=96)
            .map(|id| make_row(id, &format!("recovered-{id}"), false))
            .collect();
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: reactivated_req,
            frame: TerminalFrame {
                revision: 7,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: remaining_rows,
            },
        });
        assert!(mgr.poll_and_refresh_at(t + Duration::from_millis(20)));
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 12),
            "recovered-49"
        );
        assert!(mgr.session(tab1).unwrap().screen.is_some());
        assert!(!mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t + Duration::from_millis(25)).is_none());
    }

    #[test]
    fn closing_session_during_scheduled_recovery_stops_pump_and_ignores_late_replies() {
        let mock = MockTerminalService::new(16);
        let mut mgr = TerminalManager::new(Some(mock.clone()), Some(PathBuf::from("C:\\repo")));
        mgr.set_viewport_size(TerminalSize {
            rows: 2,
            columns: 30,
        });

        let tab1 = mgr.open_session(TerminalShell::PowerShell).unwrap();
        let req1 = mock.snapshots.lock().unwrap()[0].2;
        let mut t = Instant::now();
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: req1,
            frame: TerminalFrame {
                revision: 2,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(20, "row-20", false), make_row(21, "row-21", false)],
            },
        });
        mock.push_event(TerminalEvent::StateChanged {
            id: tab1,
            state: TerminalState::Exited { code: Some(0) },
        });
        assert!(mgr.poll_and_refresh_at(t));

        *mock.snapshot_error.lock().unwrap() = Some(TerminalError::QueueFull);
        mgr.scroll_lines(5);
        assert!(mgr.needs_event_pump());

        // Close session while in Scheduled retry -> pump stops immediately.
        mgr.close_session(tab1).unwrap();
        assert!(!mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t + Duration::from_millis(10)).is_none());

        // Late snapshot after close is ignored cleanly.
        mock.push_event(TerminalEvent::Snapshot {
            id: tab1,
            request_id: req1,
            frame: TerminalFrame {
                revision: 3,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: None,
                rows: vec![make_row(15, "late-after-close", false)],
            },
        });
        t += Duration::from_millis(20);
        assert!(!mgr.poll_and_refresh_at(t));
        assert!(!mgr.needs_event_pump());
    }

    #[test]
    fn congested_bounded_worker_keeps_interactive_input_free_and_recovers_promptly() {
        enum QueuedCmd {
            Input(TerminalInput),
            Snapshot(TerminalViewport, u64),
        }

        struct BoundedWorkerMock {
            cmd_tx: SyncSender<QueuedCmd>,
            cmd_rx: Mutex<Receiver<QueuedCmd>>,
            event_tx: SyncSender<TerminalEvent>,
            event_rx: Mutex<Option<Receiver<TerminalEvent>>>,
            state: Mutex<TerminalState>,
        }

        impl BoundedWorkerMock {
            fn new() -> Arc<Self> {
                // Mirrors DesktopTerminal's bounded COMMANDS = 16 channel without modifying C-030.
                let (cmd_tx, cmd_rx) = mpsc::sync_channel(16);
                let (event_tx, event_rx) = mpsc::sync_channel(32);
                Arc::new(Self {
                    cmd_tx,
                    cmd_rx: Mutex::new(cmd_rx),
                    event_tx,
                    event_rx: Mutex::new(Some(event_rx)),
                    state: Mutex::new(TerminalState::Running),
                })
            }

            fn push_event(&self, ev: TerminalEvent) {
                let _ = self.event_tx.try_send(ev);
            }

            fn drain_commands(&self) -> Vec<QueuedCmd> {
                let rx = self.cmd_rx.lock().unwrap();
                let mut drained = Vec::new();
                while let Ok(cmd) = rx.try_recv() {
                    drained.push(cmd);
                }
                drained
            }
        }

        impl TerminalService for BoundedWorkerMock {
            fn take_events(&self) -> Option<Receiver<TerminalEvent>> {
                self.event_rx.lock().unwrap().take()
            }

            fn open(&self, _request: TerminalOpen) -> Result<TerminalId, TerminalError> {
                Ok(TerminalId(1))
            }

            fn input(&self, _id: TerminalId, input: TerminalInput) -> Result<(), TerminalError> {
                self.cmd_tx
                    .try_send(QueuedCmd::Input(input))
                    .map_err(|_| TerminalError::QueueFull)
            }

            fn resize(&self, _id: TerminalId, _size: TerminalSize) -> Result<(), TerminalError> {
                Ok(())
            }

            fn snapshot(
                &self,
                _id: TerminalId,
                viewport: TerminalViewport,
                request_id: u64,
            ) -> Result<(), TerminalError> {
                self.cmd_tx
                    .try_send(QueuedCmd::Snapshot(viewport, request_id))
                    .map_err(|_| TerminalError::QueueFull)
            }

            fn state(&self, _id: TerminalId) -> Result<TerminalState, TerminalError> {
                Ok(*self.state.lock().unwrap())
            }

            fn close(&self, _id: TerminalId) -> Result<(), TerminalError> {
                *self.state.lock().unwrap() = TerminalState::Closed;
                Ok(())
            }

            fn shutdown(&self) -> Result<(), TerminalError> {
                *self.state.lock().unwrap() = TerminalState::Closed;
                Ok(())
            }
        }

        let worker = BoundedWorkerMock::new();
        let mut mgr = TerminalManager::new(Some(worker.clone()), Some(PathBuf::from("C:\\repo")));
        mgr.set_viewport_size(TerminalSize {
            rows: 2,
            columns: 30,
        });
        let id = mgr.open_session(TerminalShell::PowerShell).unwrap();

        // Simulate prolonged worker stall spanning far beyond fast retries + slow cycles.
        // Without a per-session unacked cap, expired snapshots would fill all 16 COMMANDS slots.
        let mut t = Instant::now();
        for _ in 0..20 {
            t += SLOW_RECOVERY_INTERVAL + Duration::from_millis(50);
            mgr.poll_and_refresh_at(t);
        }

        // Interactive input + Ctrl+C must still enqueue cleanly into the bounded 16-slot channel!
        assert!(mgr.send_text("npm test").is_ok());
        assert_eq!(mgr.handle_ctrl_c(), CtrlCOutcome::SentInterrupt);
        assert!(
            mgr.send_key(TerminalKey::Enter, TerminalModifiers::default())
                .is_ok()
        );

        // Drain the worker queue and verify snapshots remained bounded well below the 16-slot
        // command channel while all 3 interactive input commands made it through unblocked.
        let cmds = worker.drain_commands();
        let mut snap_ids = Vec::new();
        let mut inputs = Vec::new();
        for cmd in cmds {
            match cmd {
                QueuedCmd::Snapshot(TerminalViewport::Screen, req_id) => snap_ids.push(req_id),
                QueuedCmd::Snapshot(TerminalViewport::History { .. }, _) => {}
                QueuedCmd::Input(input) => inputs.push(input),
            }
        }
        assert_eq!(
            inputs,
            vec![
                TerminalInput::Text("npm test".to_owned()),
                TerminalInput::Key {
                    key: TerminalKey::Character('c'),
                    modifiers: TerminalModifiers {
                        control: true,
                        alt: false,
                        shift: false,
                    },
                },
                TerminalInput::Key {
                    key: TerminalKey::Enter,
                    modifiers: TerminalModifiers::default(),
                },
            ]
        );
        assert!(snap_ids.len() >= MAX_UNACKED_SNAPSHOTS && snap_ids.len() <= 11);

        // Worker processes those older expired snapshots (dropping them on manager does not corrupt state),
        // freeing headroom and waking screen_slot immediately on the same poll.
        for &old_req in &snap_ids {
            worker.push_event(TerminalEvent::Snapshot {
                id,
                request_id: old_req,
                frame: TerminalFrame {
                    revision: 1,
                    size: TerminalSize {
                        rows: 2,
                        columns: 30,
                    },
                    oldest_history_row: None,
                    cursor: Some(TerminalCursor {
                        row: 0,
                        column: 0,
                        visible: true,
                    }),
                    rows: vec![make_row(1, "stale-old", false), make_row(2, "", false)],
                },
            });
        }
        t += Duration::from_millis(5);
        assert!(!mgr.poll_and_refresh_at(t));

        // Fresh recovery request was dispatched immediately without waiting for another 2s cycle.
        let fresh_cmds = worker.drain_commands();
        let fresh_req = fresh_cmds
            .iter()
            .find_map(|c| match c {
                QueuedCmd::Snapshot(TerminalViewport::Screen, req) => Some(*req),
                _ => None,
            })
            .expect("fresh screen snapshot should dispatch immediately once worker drains");

        worker.push_event(TerminalEvent::Snapshot {
            id,
            request_id: fresh_req,
            frame: TerminalFrame {
                revision: 2,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: None,
                cursor: Some(TerminalCursor {
                    row: 0,
                    column: 0,
                    visible: true,
                }),
                rows: vec![make_row(1, "recovered-live", false), make_row(2, "", false)],
            },
        });
        assert!(mgr.poll_and_refresh_at(t + Duration::from_millis(5)));
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 14),
            "recovered-live"
        );
    }

    #[test]
    fn loses_eight_snapshot_replies_under_backpressure_and_recovers_screen_history_and_input() {
        enum QueuedCmd {
            Input(TerminalInput),
            Snapshot(TerminalViewport, u64),
        }

        struct DroppingEventsMock {
            cmd_tx: SyncSender<QueuedCmd>,
            cmd_rx: Mutex<Receiver<QueuedCmd>>,
            event_tx: SyncSender<TerminalEvent>,
            event_rx: Mutex<Option<Receiver<TerminalEvent>>>,
            state: Mutex<TerminalState>,
        }

        impl DroppingEventsMock {
            fn new() -> Arc<Self> {
                // Mirrors DesktopTerminal: COMMANDS = 16, EVENTS = 8 (try_send drops when full).
                let (cmd_tx, cmd_rx) = mpsc::sync_channel(16);
                let (event_tx, event_rx) = mpsc::sync_channel(8);
                Arc::new(Self {
                    cmd_tx,
                    cmd_rx: Mutex::new(cmd_rx),
                    event_tx,
                    event_rx: Mutex::new(Some(event_rx)),
                    state: Mutex::new(TerminalState::Running),
                })
            }

            fn drain_commands(&self) -> Vec<QueuedCmd> {
                let rx = self.cmd_rx.lock().unwrap();
                let mut drained = Vec::new();
                while let Ok(cmd) = rx.try_recv() {
                    drained.push(cmd);
                }
                drained
            }

            fn push_event_try(&self, ev: TerminalEvent) -> bool {
                self.event_tx.try_send(ev).is_ok()
            }
        }

        impl TerminalService for DroppingEventsMock {
            fn take_events(&self) -> Option<Receiver<TerminalEvent>> {
                self.event_rx.lock().unwrap().take()
            }

            fn open(&self, _request: TerminalOpen) -> Result<TerminalId, TerminalError> {
                Ok(TerminalId(1))
            }

            fn input(&self, _id: TerminalId, input: TerminalInput) -> Result<(), TerminalError> {
                self.cmd_tx
                    .try_send(QueuedCmd::Input(input))
                    .map_err(|_| TerminalError::QueueFull)
            }

            fn resize(&self, _id: TerminalId, _size: TerminalSize) -> Result<(), TerminalError> {
                Ok(())
            }

            fn snapshot(
                &self,
                _id: TerminalId,
                viewport: TerminalViewport,
                request_id: u64,
            ) -> Result<(), TerminalError> {
                self.cmd_tx
                    .try_send(QueuedCmd::Snapshot(viewport, request_id))
                    .map_err(|_| TerminalError::QueueFull)
            }

            fn state(&self, _id: TerminalId) -> Result<TerminalState, TerminalError> {
                Ok(*self.state.lock().unwrap())
            }

            fn close(&self, _id: TerminalId) -> Result<(), TerminalError> {
                *self.state.lock().unwrap() = TerminalState::Closed;
                Ok(())
            }

            fn shutdown(&self) -> Result<(), TerminalError> {
                *self.state.lock().unwrap() = TerminalState::Closed;
                Ok(())
            }
        }

        let worker = DroppingEventsMock::new();
        let mut mgr = TerminalManager::new(Some(worker.clone()), Some(PathBuf::from("C:\\repo")));
        mgr.set_viewport_size(TerminalSize {
            rows: 2,
            columns: 30,
        });
        let id = mgr.open_session(TerminalShell::PowerShell).unwrap();
        let mut t = Instant::now();

        // Populate initial screen with scrollback history (rows 1..=20 in history, 21..=22 on screen).
        let init_req = match worker.drain_commands().pop().unwrap() {
            QueuedCmd::Snapshot(TerminalViewport::Screen, req) => req,
            _ => panic!("expected initial screen snapshot"),
        };
        assert!(worker.push_event_try(TerminalEvent::Snapshot {
            id,
            request_id: init_req,
            frame: TerminalFrame {
                revision: 2,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: true,
                }),
                rows: vec![
                    make_row(21, "initial-21", false),
                    make_row(22, "initial-22", false),
                ],
            },
        }));
        assert!(mgr.poll_and_refresh_at(t));

        // Scroll up to request history AND trigger a new screen revision via FrameChanged.
        mgr.scroll_lines(2);
        let _ = worker.push_event_try(TerminalEvent::FrameChanged { id, revision: 5 });
        t += Duration::from_millis(10);
        mgr.poll_and_refresh_at(t);

        // Simulate worker popping 8 consecutive Snapshot commands while the shared 8-slot
        // event channel silently discards every Snapshot reply (try_send failure).
        // Never deliver any of those 8 dropped replies later!
        let mut dropped_count = 0usize;
        let mut received_inputs = Vec::new();
        for _ in 0..40 {
            let cmds = worker.drain_commands();
            for cmd in cmds {
                match cmd {
                    QueuedCmd::Snapshot(_, _) => dropped_count += 1,
                    QueuedCmd::Input(input) => received_inputs.push(input),
                }
            }
            if dropped_count >= 8 {
                break;
            }
            t += SLOW_RECOVERY_INTERVAL;
            mgr.poll_and_refresh_at(t);
        }
        assert!(
            dropped_count >= 8,
            "expected at least 8 dropped snapshot replies, got {dropped_count}"
        );
        // After 8 dropped replies (at throttle ceiling), interactive input remains unblocked.
        assert!(mgr.send_text("echo ok").is_ok());
        // After send_text, scroll snapped back to live; scroll up again so both screen
        // and history need recovery after the 8 dropped replies.
        mgr.scroll_lines(2);
        assert!(
            mgr.send_key(TerminalKey::Up, TerminalModifiers::default())
                .is_ok()
        );
        // Scroll up once more after send_key reset scroll to 0.
        mgr.scroll_lines(2);
        for cmd in worker.drain_commands() {
            if let QueuedCmd::Input(input) = cmd {
                received_inputs.push(input);
            }
        }
        assert_eq!(
            received_inputs,
            vec![
                TerminalInput::Text("echo ok".to_owned()),
                TerminalInput::Key {
                    key: TerminalKey::Up,
                    modifiers: TerminalModifiers::default(),
                },
            ]
        );

        // Worker and event channel are now completely free, WITHOUT delivering any old reply.
        // Pump must remain active and automatically recover both screen and history without user input.
        assert!(mgr.needs_event_pump());
        let mut recovered_screen = false;
        let mut recovered_history = false;
        for _ in 0..400 {
            let delay = mgr.next_poll_delay(t).expect("pump should stay scheduled");
            t += delay;
            mgr.poll_and_refresh_at(t);
            for cmd in worker.drain_commands() {
                match cmd {
                    QueuedCmd::Snapshot(TerminalViewport::Screen, req) => {
                        assert!(worker.push_event_try(TerminalEvent::Snapshot {
                            id,
                            request_id: req,
                            frame: TerminalFrame {
                                revision: 6,
                                size: TerminalSize {
                                    rows: 2,
                                    columns: 30,
                                },
                                oldest_history_row: Some(1),
                                cursor: Some(TerminalCursor {
                                    row: 1,
                                    column: 0,
                                    visible: true,
                                }),
                                rows: vec![
                                    make_row(21, "after-drop-21", false),
                                    make_row(22, "after-drop-22", false),
                                ],
                            },
                        }));
                        recovered_screen = true;
                    }
                    QueuedCmd::Snapshot(TerminalViewport::History { .. }, req) => {
                        assert!(worker.push_event_try(TerminalEvent::Snapshot {
                            id,
                            request_id: req,
                            frame: TerminalFrame {
                                revision: 6,
                                size: TerminalSize {
                                    rows: 2,
                                    columns: 30,
                                },
                                oldest_history_row: Some(1),
                                cursor: None,
                                rows: vec![
                                    make_row(19, "recovered-hist-19", false),
                                    make_row(20, "recovered-hist-20", false),
                                ],
                            },
                        }));
                        recovered_history = true;
                    }
                    QueuedCmd::Input(_) => {}
                }
            }
            if recovered_screen && recovered_history {
                t += Duration::from_millis(10);
                assert!(mgr.poll_and_refresh_at(t));
                break;
            }
        }
        assert!(
            recovered_screen && recovered_history,
            "both screen ({recovered_screen}) and history ({recovered_history}) must recover"
        );
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 17),
            "recovered-hist-19"
        );
        mgr.scroll_to_bottom();
        assert_eq!(
            extract_row_selection(mgr.active_visible_rows().0[0], 0, 13),
            "after-drop-21"
        );
        // Settle process to Exited and confirm zero residual pump activity.
        *worker.state.lock().unwrap() = TerminalState::Exited { code: Some(0) };
        assert!(mgr.poll_and_refresh_at(t + Duration::from_millis(15)));
        let exit_req = worker
            .drain_commands()
            .into_iter()
            .find_map(|cmd| match cmd {
                QueuedCmd::Snapshot(TerminalViewport::Screen, req) => Some(req),
                _ => None,
            })
            .unwrap();
        assert!(worker.push_event_try(TerminalEvent::Snapshot {
            id,
            request_id: exit_req,
            frame: TerminalFrame {
                revision: 6,
                size: TerminalSize {
                    rows: 2,
                    columns: 30,
                },
                oldest_history_row: Some(1),
                cursor: Some(TerminalCursor {
                    row: 1,
                    column: 0,
                    visible: false,
                }),
                rows: vec![
                    make_row(21, "after-drop-21", false),
                    make_row(22, "after-drop-22", false),
                ],
            },
        }));
        assert!(mgr.poll_and_refresh_at(t + Duration::from_millis(20)));
        assert!(!mgr.needs_event_pump());
        assert!(mgr.next_poll_delay(t + Duration::from_millis(25)).is_none());
    }
}
