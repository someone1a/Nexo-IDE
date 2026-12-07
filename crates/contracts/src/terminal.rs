//! Nonblocking boundary between the native UI and terminal workers.

use std::{path::PathBuf, sync::mpsc::Receiver};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TerminalId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalShell {
    PowerShell,
    Cmd,
    Bash,
    Zsh,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalSize {
    pub rows: u16,
    pub columns: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalOpen {
    pub shell: TerminalShell,
    pub working_directory: PathBuf,
    pub size: TerminalSize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalKey {
    Character(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Function(u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TerminalModifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TerminalInput {
    Text(String),
    Paste(String),
    Key {
        key: TerminalKey,
        modifiers: TerminalModifiers,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalViewport {
    Screen,
    History { first_row: u64, row_count: u16 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalColor {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TerminalAttributes {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub hidden: bool,
    pub strikeout: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalCell {
    pub text: String,
    /// Zero denotes the continuation of a wide cell.
    pub width: u8,
    pub foreground: TerminalColor,
    pub background: TerminalColor,
    pub attributes: TerminalAttributes,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalRow {
    pub id: u64,
    pub cells: Vec<TerminalCell>,
    pub wraps_to_next: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalCursor {
    pub row: u16,
    pub column: u16,
    pub visible: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalFrame {
    pub revision: u64,
    pub size: TerminalSize,
    pub oldest_history_row: Option<u64>,
    pub cursor: Option<TerminalCursor>,
    pub rows: Vec<TerminalRow>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalError {
    Unavailable,
    UnsupportedPlatform,
    ShellNotFound,
    InvalidWorkingDirectory,
    InvalidDimensions,
    InvalidSession,
    QueueFull,
    LimitExceeded,
    ProcessFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalState {
    Opening,
    Running,
    Closing,
    Exited { code: Option<i32> },
    Closed,
    Failed(TerminalError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TerminalEvent {
    StateChanged {
        id: TerminalId,
        state: TerminalState,
    },
    FrameChanged {
        id: TerminalId,
        revision: u64,
    },
    Snapshot {
        id: TerminalId,
        request_id: u64,
        frame: TerminalFrame,
    },
}

/// UI-facing operations return promptly without waiting for the PTY or a worker.
/// Starting a session requires an explicit `open` call. A successful enqueue
/// does not guarantee that the underlying process or operation succeeds.
pub trait TerminalService: Send + Sync {
    /// Take the single bounded event receiver. Consumers use nonblocking reads.
    fn take_events(&self) -> Option<Receiver<TerminalEvent>>;

    fn open(&self, request: TerminalOpen) -> Result<TerminalId, TerminalError>;
    fn input(&self, id: TerminalId, input: TerminalInput) -> Result<(), TerminalError>;
    fn resize(&self, id: TerminalId, size: TerminalSize) -> Result<(), TerminalError>;

    /// Request a bounded snapshot and correlate it by request ID. When a
    /// notification is lost to backpressure, the consumer can request again.
    fn snapshot(
        &self,
        id: TerminalId,
        viewport: TerminalViewport,
        request_id: u64,
    ) -> Result<(), TerminalError>;

    /// Read the worker's published state, including when an event was coalesced.
    fn state(&self, id: TerminalId) -> Result<TerminalState, TerminalError>;

    /// Close a known session. Repeated requests for it are idempotent.
    fn close(&self, id: TerminalId) -> Result<(), TerminalError>;

    /// Begin shutdown of all sessions. Per-session state reports completion.
    fn shutdown(&self) -> Result<(), TerminalError>;
}
