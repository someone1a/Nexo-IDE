use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

use alacritty_terminal::term::TermMode;
use crossbeam_channel::{Sender, bounded, never, select};
use nexo_contracts::terminal::*;

use crate::{emulator::Emulator, windows::Pty};

const MAX_SESSIONS: usize = 4;
const MAX_RECORDS: usize = 32;
const COMMANDS: usize = 16;
const EVENTS: usize = 8;
const INPUT_BYTES: usize = 16 * 1024;
const MAX_ROWS: u16 = 120;
const MAX_COLUMNS: u16 = 240;
const MAX_HISTORY_REQUEST: u16 = 80;
const NOTICE_INTERVAL: Duration = Duration::from_millis(33);
const EXIT_POLL: Duration = Duration::from_millis(50);
const OUTPUT_PER_INTERVAL: usize = 64 * 1024;

type Result<T> = std::result::Result<T, TerminalError>;

/// Creates channels and bookkeeping only. All PTY work starts on explicit open.
pub struct DesktopTerminal {
    sessions: Mutex<Sessions>,
    event_tx: SyncSender<TerminalEvent>,
    event_rx: Mutex<Option<Receiver<TerminalEvent>>>,
}

struct Sessions {
    next: u64,
    stopped: bool,
    records: HashMap<TerminalId, Arc<Session>>,
    order: VecDeque<TerminalId>,
}

struct Session {
    status: Mutex<TerminalState>,
    commands: Sender<Command>,
    wake: Sender<()>,
}

enum Command {
    Input(TerminalInput),
    Resize(TerminalSize),
    Snapshot(TerminalViewport, u64),
}

impl Default for DesktopTerminal {
    fn default() -> Self {
        Self::new()
    }
}
impl DesktopTerminal {
    pub fn new() -> Self {
        let (event_tx, event_rx) = mpsc::sync_channel(EVENTS);
        Self {
            sessions: Mutex::new(Sessions {
                next: 1,
                stopped: false,
                records: HashMap::new(),
                order: VecDeque::new(),
            }),
            event_tx,
            event_rx: Mutex::new(Some(event_rx)),
        }
    }

    fn session(&self, id: TerminalId) -> Result<Arc<Session>> {
        self.sessions
            .lock()
            .unwrap()
            .records
            .get(&id)
            .cloned()
            .ok_or(TerminalError::InvalidSession)
    }

    fn enqueue(&self, id: TerminalId, command: Command) -> Result<()> {
        let session = self.session(id)?;
        let state = session.status.lock().unwrap();
        let permitted = match &command {
            Command::Snapshot(_, _) => matches!(
                *state,
                TerminalState::Opening | TerminalState::Running | TerminalState::Exited { .. }
            ),
            _ => matches!(*state, TerminalState::Opening | TerminalState::Running),
        };
        if !permitted {
            return Err(TerminalError::InvalidSession);
        }
        // All producers hold the status lock through try_send. Only the
        // consumer can change occupancy here, and it can only free slots.
        // A lost event must not cost a permit after the worker took its command.
        if matches!(command, Command::Snapshot(..)) && session.commands.len() >= COMMANDS / 2 {
            return Err(TerminalError::QueueFull);
        }
        session.commands.try_send(command).map_err(|error| {
            if error.is_full() {
                TerminalError::QueueFull
            } else {
                TerminalError::InvalidSession
            }
        })
    }
}

impl TerminalService for DesktopTerminal {
    fn take_events(&self) -> Option<Receiver<TerminalEvent>> {
        self.event_rx.lock().unwrap().take()
    }

    fn open(&self, request: TerminalOpen) -> Result<TerminalId> {
        validate_size(request.size)?;
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.stopped {
            return Err(TerminalError::Unavailable);
        }
        if sessions
            .records
            .values()
            .filter(|record| live(*record.status.lock().unwrap()))
            .count()
            >= MAX_SESSIONS
        {
            return Err(TerminalError::LimitExceeded);
        }
        if sessions.records.len() == MAX_RECORDS {
            let prune = sessions
                .order
                .iter()
                .position(|id| !live(*sessions.records[id].status.lock().unwrap()))
                .ok_or(TerminalError::LimitExceeded)?;
            let old = sessions.order.remove(prune).unwrap();
            sessions.records.remove(&old);
        }
        let id = TerminalId(sessions.next);
        sessions.next = sessions
            .next
            .checked_add(1)
            .ok_or(TerminalError::LimitExceeded)?;
        let (commands, requests) = bounded(COMMANDS);
        let (wake, wake_rx) = bounded(1);
        let session = Arc::new(Session {
            status: Mutex::new(TerminalState::Opening),
            commands,
            wake,
        });
        let worker = session.clone();
        let events = self.event_tx.clone();
        std::thread::Builder::new()
            .name("nexo-terminal".into())
            .spawn(move || {
                let state = run(id, &worker, &events, requests, wake_rx, request);
                publish(id, &worker, &events, state);
            })
            .map_err(|_| TerminalError::Unavailable)?;
        sessions.records.insert(id, session);
        sessions.order.push_back(id);
        Ok(id)
    }

    fn input(&self, id: TerminalId, input: TerminalInput) -> Result<()> {
        if matches!(&input, TerminalInput::Text(text) | TerminalInput::Paste(text) if text.len() > INPUT_BYTES)
        {
            return Err(TerminalError::LimitExceeded);
        }
        if matches!(input, TerminalInput::Key { key: TerminalKey::Function(index), .. } if !(1..=12).contains(&index))
        {
            return Err(TerminalError::LimitExceeded);
        }
        self.enqueue(id, Command::Input(input))
    }

    fn resize(&self, id: TerminalId, size: TerminalSize) -> Result<()> {
        validate_size(size)?;
        self.enqueue(id, Command::Resize(size))
    }

    fn snapshot(&self, id: TerminalId, viewport: TerminalViewport, request_id: u64) -> Result<()> {
        if matches!(viewport, TerminalViewport::History { row_count, .. } if row_count == 0 || row_count > MAX_HISTORY_REQUEST)
        {
            return Err(TerminalError::LimitExceeded);
        }
        self.enqueue(id, Command::Snapshot(viewport, request_id))
    }

    fn state(&self, id: TerminalId) -> Result<TerminalState> {
        Ok(*self.session(id)?.status.lock().unwrap())
    }

    fn close(&self, id: TerminalId) -> Result<()> {
        request_close(self.session(id)?.as_ref(), id, &self.event_tx);
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        let mut sessions = self.sessions.lock().unwrap();
        sessions.stopped = true;
        for (&id, session) in &sessions.records {
            request_close(session, id, &self.event_tx);
        }
        Ok(())
    }
}

impl Drop for DesktopTerminal {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn validate_size(size: TerminalSize) -> Result<()> {
    if !(1..=MAX_ROWS).contains(&size.rows) || !(2..=MAX_COLUMNS).contains(&size.columns) {
        return Err(TerminalError::InvalidDimensions);
    }
    Ok(())
}

fn live(state: TerminalState) -> bool {
    !matches!(state, TerminalState::Closed | TerminalState::Failed(_))
}

fn request_close(session: &Session, id: TerminalId, events: &SyncSender<TerminalEvent>) {
    let mut state = session.status.lock().unwrap();
    if live(*state) && *state != TerminalState::Closing {
        *state = TerminalState::Closing;
        let _ = events.try_send(TerminalEvent::StateChanged { id, state: *state });
        let _ = session.wake.try_send(());
    }
}

fn publish(
    id: TerminalId,
    session: &Session,
    events: &SyncSender<TerminalEvent>,
    state: TerminalState,
) {
    let mut current = session.status.lock().unwrap();
    if *current == TerminalState::Closing
        && matches!(state, TerminalState::Running | TerminalState::Exited { .. })
    {
        return;
    }
    *current = state;
    let _ = events.try_send(TerminalEvent::StateChanged { id, state });
}

fn run(
    id: TerminalId,
    session: &Session,
    events: &SyncSender<TerminalEvent>,
    requests: crossbeam_channel::Receiver<Command>,
    wake: crossbeam_channel::Receiver<()>,
    request: TerminalOpen,
) -> TerminalState {
    if wake.try_recv().is_ok() {
        return TerminalState::Closed;
    }
    let mut pty = match Pty::open(&request) {
        Ok(pty) => pty,
        Err(error) => return TerminalState::Failed(error),
    };
    let (reply_tx, replies) = mpsc::sync_channel(4);
    let mut emulator = Emulator::new(request.size, reply_tx);
    let mut revision = 1;
    let mut announced = 0;
    let mut last_notice = Instant::now() - NOTICE_INTERVAL;
    let mut last_exit_poll = Instant::now();
    let mut pending = None;
    let mut output_budget = OUTPUT_PER_INTERVAL;
    let mut output = pty.output.clone();
    let mut exited = false;
    publish(id, session, events, TerminalState::Running);
    loop {
        if wake.try_recv().is_ok() {
            break;
        }
        if revision != announced && last_notice.elapsed() >= NOTICE_INTERVAL {
            if events
                .try_send(TerminalEvent::FrameChanged { id, revision })
                .is_ok()
            {
                announced = revision;
            }
            last_notice = Instant::now();
        }
        if !exited && last_exit_poll.elapsed() >= EXIT_POLL {
            last_exit_poll = Instant::now();
            output_budget = OUTPUT_PER_INTERVAL;
            if let Some(code) = pty.exit_code() {
                for bytes in output.try_iter().take(8) {
                    emulator.advance(&bytes);
                    revision += 1;
                }
                if !pty.close() {
                    return TerminalState::Failed(TerminalError::ProcessFailed);
                }
                publish(
                    id,
                    session,
                    events,
                    TerminalState::Exited { code: Some(code) },
                );
                output = never();
                pending = None;
                exited = true;
            }
        }
        if emulator.flush_synchronized() {
            revision += 1;
        }
        if !exited {
            if pending.is_none() {
                pending = replies.try_recv().ok();
            }
            if let (Some(sender), Some(bytes)) = (&pty.input, pending.take()) {
                match sender.try_send(bytes) {
                    Err(error) if error.is_full() => pending = Some(error.into_inner()),
                    Err(_) => return TerminalState::Failed(TerminalError::ProcessFailed),
                    Ok(()) => {}
                }
            }
        }

        // Stop accepting more commands while committed input waits for space in
        // the OS pipe writer. A dedicated signal always permits cancellation.
        let blocked = never();
        let commands = if pending.is_some() {
            &blocked
        } else {
            &requests
        };
        let interval = if pending.is_some() {
            Duration::from_millis(10)
        } else {
            EXIT_POLL
        };
        let blocked_output = never();
        let stream = if output_budget == 0 {
            &blocked_output
        } else {
            &output
        };
        select! {
            recv(wake) -> _ => break,
            recv(stream) -> message => match message {
                Ok(bytes) => { output_budget = output_budget.saturating_sub(bytes.len()); emulator.advance(&bytes); revision += 1; }
                Err(_) => output = never(),
            },
            recv(commands) -> message => match message {
                Ok(Command::Input(input)) if !exited => pending = Some(encode(input, emulator.mode())),
                Ok(Command::Resize(size)) if !exited => {
                    if let Err(error) = pty.resize(size) { return TerminalState::Failed(error); }
                    emulator.resize(size);
                    revision += 1;
                }
                Ok(Command::Snapshot(viewport, request_id)) => {
                    let frame = emulator.snapshot(viewport, revision);
                    let _ = events.try_send(TerminalEvent::Snapshot { id, request_id, frame });
                }
                Ok(_) => {}
                Err(_) => break,
            },
            default(interval) => {}
        }
    }
    if pty.close() {
        TerminalState::Closed
    } else {
        TerminalState::Failed(TerminalError::ProcessFailed)
    }
}

fn encode(input: TerminalInput, mode: TermMode) -> Vec<u8> {
    match input {
        TerminalInput::Text(text) => text.into_bytes(),
        TerminalInput::Paste(text) => {
            let mut bytes = Vec::with_capacity(text.len() + 12);
            let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
            if bracketed {
                bytes.extend_from_slice(b"\x1b[200~");
            }
            bytes.extend(
                text.bytes()
                    .filter(|byte| *byte >= 0x20 || matches!(byte, b'\n' | b'\r' | b'\t')),
            );
            if bracketed {
                bytes.extend_from_slice(b"\x1b[201~");
            }
            bytes
        }
        TerminalInput::Key { key, modifiers } => key_bytes(key, modifiers, mode),
    }
}

fn key_bytes(key: TerminalKey, mods: TerminalModifiers, mode: TermMode) -> Vec<u8> {
    let modifier = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control);
    let named = match key {
        TerminalKey::Up => Some('A'),
        TerminalKey::Down => Some('B'),
        TerminalKey::Right => Some('C'),
        TerminalKey::Left => Some('D'),
        TerminalKey::Home => Some('H'),
        TerminalKey::End => Some('F'),
        TerminalKey::Function(1..=4) => {
            let TerminalKey::Function(index) = key else {
                unreachable!()
            };
            Some(char::from(b'P' + index - 1))
        }
        _ => None,
    };
    if let Some(code) = named {
        return if modifier != 1 {
            format!("\x1b[1;{modifier}{code}")
        } else if mode.contains(TermMode::APP_CURSOR) || matches!(key, TerminalKey::Function(_)) {
            format!("\x1bO{code}")
        } else {
            format!("\x1b[{code}")
        }
        .into_bytes();
    }
    let tilde = match key {
        TerminalKey::Insert => Some(2),
        TerminalKey::Delete => Some(3),
        TerminalKey::PageUp => Some(5),
        TerminalKey::PageDown => Some(6),
        TerminalKey::Function(index @ 5..=12) => {
            Some([15, 17, 18, 19, 20, 21, 23, 24][usize::from(index - 5)])
        }
        _ => None,
    };
    if let Some(code) = tilde {
        return if modifier == 1 {
            format!("\x1b[{code}~")
        } else {
            format!("\x1b[{code};{modifier}~")
        }
        .into_bytes();
    }
    let mut bytes = Vec::new();
    if mods.alt {
        bytes.push(0x1b);
    }
    match key {
        TerminalKey::Character(character) => {
            let ctrl = character.to_ascii_uppercase();
            if mods.control && (('@'..='_').contains(&ctrl) || ctrl == ' ') {
                bytes.push((ctrl as u8) & 0x1f);
            } else {
                bytes.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
        TerminalKey::Enter => bytes.push(b'\r'),
        TerminalKey::Backspace => bytes.push(if mods.control { 8 } else { 127 }),
        TerminalKey::Tab if mods.shift => bytes.extend_from_slice(b"\x1b[Z"),
        TerminalKey::Tab => bytes.push(b'\t'),
        TerminalKey::Escape => bytes.push(0x1b),
        _ => {}
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_bypasses_a_full_mailbox_and_states_remain_queryable() {
        let service = DesktopTerminal::new();
        let (commands, _requests) = bounded(1);
        let (wake, notice) = bounded(1);
        let id = TerminalId(1);
        let session = Arc::new(Session {
            status: Mutex::new(TerminalState::Running),
            commands,
            wake,
        });
        service.sessions.lock().unwrap().records.insert(id, session);
        let input = TerminalInput::Text("nexo".into());
        assert_eq!(service.input(id, input.clone()), Ok(()));
        assert_eq!(service.input(id, input), Err(TerminalError::QueueFull));
        assert_eq!(
            service.input(id, TerminalInput::Paste("a".repeat(INPUT_BYTES + 1))),
            Err(TerminalError::LimitExceeded)
        );
        service.close(id).unwrap();
        service.close(id).unwrap();
        assert_eq!(service.state(id), Ok(TerminalState::Closing));
        assert_eq!(notice.try_recv(), Ok(()));
        assert!(notice.try_recv().is_err());
    }

    #[test]
    fn stalled_snapshot_probes_leave_input_capacity_and_recover_without_events() {
        let service = DesktopTerminal::new();
        let (commands, requests) = bounded(COMMANDS);
        let (wake, _notice) = bounded(1);
        let id = TerminalId(1);
        let session = Arc::new(Session {
            status: Mutex::new(TerminalState::Running),
            commands,
            wake,
        });
        service.sessions.lock().unwrap().records.insert(id, session);
        for request in 1..=1024 {
            let result = service.snapshot(id, TerminalViewport::Screen, request);
            if request <= (COMMANDS / 2) as u64 {
                assert_eq!(result, Ok(()));
            } else {
                assert_eq!(result, Err(TerminalError::QueueFull));
            }
        }
        for _ in 0..COMMANDS / 2 {
            service.input(id, TerminalInput::Text("x".into())).unwrap();
        }
        assert_eq!(requests.len(), COMMANDS);
        assert_eq!(requests.try_iter().count(), COMMANDS);
        assert_eq!(service.snapshot(id, TerminalViewport::Screen, 1025), Ok(()));
    }

    #[test]
    fn encodes_ctrl_c_and_guards_bracketed_paste() {
        assert_eq!(
            encode(
                TerminalInput::Key {
                    key: TerminalKey::Character('c'),
                    modifiers: TerminalModifiers {
                        control: true,
                        ..TerminalModifiers::default()
                    },
                },
                TermMode::empty()
            ),
            vec![3]
        );
        assert_eq!(
            encode(
                TerminalInput::Paste("a\x1b[201~\nb".into()),
                TermMode::BRACKETED_PASTE
            ),
            b"\x1b[200~a[201~\nb\x1b[201~"
        );
    }
}
