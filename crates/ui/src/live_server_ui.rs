//! Native GPUI Live Server state machine and status bar integration (`A-034`).
//!
//! Consumes the `C-034` / `C-034-S02` workspace preview bridge off the UI thread,
//! validating workspace identity on async completion, keeping capability URLs strictly
//! in memory (never logged or persisted), opening local browser URLs only on explicit
//! user action, and shutting down active servers when switching workspaces or closing.

use std::io::{self, ErrorKind};

use nexo_contracts::WorkspaceId;

/// Handle to a running local static preview server (implemented by `nexo_workspace::live::LiveServer`).
pub trait LivePreviewHandle: Send {
    fn port(&self) -> u16;
    /// Treat as a session capability; never log or persist.
    fn url(&self) -> &str;
    fn running(&self) -> bool;
    fn cancel(&self);
    /// Waits for port release off the UI thread.
    fn stop(self: Box<Self>) -> io::Result<()>;
}

/// Optional Live Server start capability exposed by a `WorkspaceBackend`.
pub trait LivePreviewBackend: Send + Sync {
    /// Starts local preview bound to `port` (`0` selects a free port) and returns
    /// the workspace identity alongside the running server handle.
    fn start_live_preview(
        &self,
        port: u16,
    ) -> io::Result<(WorkspaceId, Box<dyn LivePreviewHandle>)>;
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum LiveServerStatus {
    #[default]
    Stopped,
    Starting,
    Running {
        workspace_id: WorkspaceId,
        port: u16,
        auto_reload: bool,
    },
    Stopping {
        port: u16,
    },
    Error(String),
}

#[derive(Default)]
pub struct LiveServerUiState {
    pub status: LiveServerStatus,
    pub desired_port: u16,
    pub pending_seq: u64,
    active_handle: Option<Box<dyn LivePreviewHandle>>,
    /// Session-scoped loopback URL kept strictly in memory (never logged/persisted).
    url_in_memory: Option<String>,
}

impl std::fmt::Debug for LiveServerUiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveServerUiState")
            .field("status", &self.status)
            .field("desired_port", &self.desired_port)
            .field("pending_seq", &self.pending_seq)
            .field("has_handle", &self.active_handle.is_some())
            .field("has_url", &self.url_in_memory.is_some())
            .finish()
    }
}

pub enum FinishStartOutcome {
    Started {
        port: u16,
        auto_reload: bool,
    },
    Failed(String),
    IgnoredStale {
        stale_handle: Option<Box<dyn LivePreviewHandle>>,
    },
}

pub enum FinishStopOutcome {
    Stopped(Option<u16>),
    Failed(String),
    IgnoredStale,
}

impl LiveServerUiState {
    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            LiveServerStatus::Starting | LiveServerStatus::Stopping { .. }
        )
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, LiveServerStatus::Running { .. })
            && self.active_handle.as_ref().is_some_and(|h| h.running())
    }

    pub fn active_port(&self) -> Option<u16> {
        match self.status {
            LiveServerStatus::Running { port, .. } | LiveServerStatus::Stopping { port } => {
                Some(port)
            }
            _ => None,
        }
    }

    pub fn session_url(&self) -> Option<&str> {
        if self.is_running() {
            self.url_in_memory.as_deref()
        } else {
            None
        }
    }

    pub fn pill_label(&self) -> String {
        match &self.status {
            LiveServerStatus::Stopped => "Go Live".to_string(),
            LiveServerStatus::Starting => "Go Live…".to_string(),
            LiveServerStatus::Running {
                port,
                auto_reload: true,
                ..
            } => format!("Live :{port} · Auto"),
            LiveServerStatus::Running {
                port,
                auto_reload: false,
                ..
            } => format!("Live :{port}"),
            LiveServerStatus::Stopping { port } => format!("Deteniendo :{port}…"),
            LiveServerStatus::Error(_) => "Go Live (Error)".to_string(),
        }
    }

    pub fn begin_start(&mut self) -> Option<(u64, u16)> {
        if self.is_busy() || self.active_handle.is_some() {
            return None;
        }
        self.pending_seq = self.pending_seq.wrapping_add(1);
        self.url_in_memory = None;
        self.status = LiveServerStatus::Starting;
        Some((self.pending_seq, self.desired_port))
    }

    pub fn finish_start(
        &mut self,
        seq: u64,
        expected_workspace: (WorkspaceId, u64),
        current_workspace: Option<(WorkspaceId, u64)>,
        result: io::Result<(WorkspaceId, Box<dyn LivePreviewHandle>)>,
    ) -> FinishStartOutcome {
        let workspace_matches = current_workspace == Some(expected_workspace);
        if seq != self.pending_seq
            || !workspace_matches
            || !matches!(self.status, LiveServerStatus::Starting)
        {
            let stale_handle = result.ok().map(|(_, handle)| {
                handle.cancel();
                handle
            });
            return FinishStartOutcome::IgnoredStale { stale_handle };
        }

        match result {
            Ok((returned_ws, handle)) => {
                if returned_ws != expected_workspace.0 {
                    handle.cancel();
                    let msg = "Live Server respondió para otro workspace activo.".to_string();
                    self.status = LiveServerStatus::Error(msg.clone());
                    return FinishStartOutcome::IgnoredStale {
                        stale_handle: Some(handle),
                    };
                }
                let port = handle.port();
                let url = handle.url().to_string();
                self.url_in_memory = Some(url);
                self.active_handle = Some(handle);
                self.status = LiveServerStatus::Running {
                    workspace_id: returned_ws,
                    port,
                    auto_reload: true,
                };
                FinishStartOutcome::Started {
                    port,
                    auto_reload: true,
                }
            }
            Err(err) => {
                let msg = format_live_server_error(self.desired_port, &err);
                self.status = LiveServerStatus::Error(msg.clone());
                FinishStartOutcome::Failed(msg)
            }
        }
    }

    pub fn begin_stop(&mut self) -> Option<(u64, u16, Box<dyn LivePreviewHandle>)> {
        let handle = self.active_handle.take()?;
        let port = match self.status {
            LiveServerStatus::Running { port, .. } => port,
            _ => handle.port(),
        };
        self.pending_seq = self.pending_seq.wrapping_add(1);
        self.url_in_memory = None;
        self.status = LiveServerStatus::Stopping { port };
        Some((self.pending_seq, port, handle))
    }

    pub fn finish_stop(
        &mut self,
        seq: u64,
        stopped_port: u16,
        result: io::Result<()>,
    ) -> FinishStopOutcome {
        if seq != self.pending_seq {
            return FinishStopOutcome::IgnoredStale;
        }
        match result {
            Ok(()) => {
                self.status = LiveServerStatus::Stopped;
                FinishStopOutcome::Stopped(Some(stopped_port))
            }
            Err(err) => {
                let msg = format!("Error al detener puerto {stopped_port}: {err}");
                self.status = LiveServerStatus::Error(msg.clone());
                FinishStopOutcome::Failed(msg)
            }
        }
    }

    /// Cancels any active handle and invalidates in-flight starts on workspace switch.
    pub fn cancel_for_workspace_switch(&mut self) -> Option<Box<dyn LivePreviewHandle>> {
        self.pending_seq = self.pending_seq.wrapping_add(1);
        self.url_in_memory = None;
        self.status = LiveServerStatus::Stopped;
        let handle = self.active_handle.take();
        if let Some(h) = &handle {
            h.cancel();
        }
        handle
    }

    /// Non-blocking immediate cancellation used during shell `Drop`.
    pub fn cancel_immediate(&mut self) {
        self.pending_seq = self.pending_seq.wrapping_add(1);
        self.url_in_memory = None;
        self.status = LiveServerStatus::Stopped;
        if let Some(handle) = self.active_handle.take() {
            handle.cancel();
        }
    }
}

pub fn format_live_server_error(desired_port: u16, err: &io::Error) -> String {
    match err.kind() {
        ErrorKind::AddrInUse => {
            if desired_port > 0 {
                format!("Puerto {desired_port} ocupado (conflicto de puerto).")
            } else {
                "Conflicto de puerto al iniciar Live Server.".to_string()
            }
        }
        ErrorKind::PermissionDenied => "Permiso denegado al abrir puerto local.".to_string(),
        _ => format!("No se pudo iniciar Live Server: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct MockLiveHandle {
        port: u16,
        url: String,
        running: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
    }

    impl LivePreviewHandle for MockLiveHandle {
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
            self.cancelled.store(true, Ordering::Release);
            self.running.store(false, Ordering::Release);
        }

        fn stop(self: Box<Self>) -> io::Result<()> {
            self.cancel();
            Ok(())
        }
    }

    #[test]
    fn live_server_state_validates_workspace_conflict_and_stop() {
        let mut state = LiveServerUiState::default();
        assert_eq!(state.pill_label(), "Go Live");

        let (seq, _) = state.begin_start().unwrap();
        assert_eq!(state.pill_label(), "Go Live…");

        // Stale workspace response must cancel handle and ignore.
        let stale_cancelled = Arc::new(AtomicBool::new(false));
        let stale_handle = Box::new(MockLiveHandle {
            port: 5500,
            url: "http://127.0.0.1:5500/nonce/".into(),
            running: Arc::new(AtomicBool::new(true)),
            cancelled: stale_cancelled.clone(),
        });
        let outcome = state.finish_start(
            seq,
            (WorkspaceId(1), 1),
            Some((WorkspaceId(2), 2)),
            Ok((WorkspaceId(1), stale_handle)),
        );
        assert!(matches!(outcome, FinishStartOutcome::IgnoredStale { .. }));
        assert!(stale_cancelled.load(Ordering::Acquire));

        // Reset via workspace switch, then simulate AddrInUse conflict.
        assert!(state.cancel_for_workspace_switch().is_none());
        state.desired_port = 5500;
        let (seq2, _) = state.begin_start().unwrap();
        let err_outcome = state.finish_start(
            seq2,
            (WorkspaceId(2), 2),
            Some((WorkspaceId(2), 2)),
            Err(io::Error::new(ErrorKind::AddrInUse, "busy")),
        );
        assert!(matches!(err_outcome, FinishStartOutcome::Failed(_)));
        assert_eq!(state.pill_label(), "Go Live (Error)");
        assert!(state.session_url().is_none());

        // Start cleanly and stop cleanly.
        state.desired_port = 0;
        let (seq3, _) = state.begin_start().unwrap();
        let ok_handle = Box::new(MockLiveHandle {
            port: 51234,
            url: "http://127.0.0.1:51234/secret/".into(),
            running: Arc::new(AtomicBool::new(true)),
            cancelled: Arc::new(AtomicBool::new(false)),
        });
        let ok_outcome = state.finish_start(
            seq3,
            (WorkspaceId(2), 2),
            Some((WorkspaceId(2), 2)),
            Ok((WorkspaceId(2), ok_handle)),
        );
        assert!(matches!(
            ok_outcome,
            FinishStartOutcome::Started {
                port: 51234,
                auto_reload: true
            }
        ));
        assert_eq!(state.pill_label(), "Live :51234 · Auto");
        assert_eq!(state.session_url(), Some("http://127.0.0.1:51234/secret/"));

        let (stop_seq, port, handle) = state.begin_stop().unwrap();
        assert!(state.session_url().is_none());
        handle.stop().unwrap();
        assert!(matches!(
            state.finish_stop(stop_seq, port, Ok(())),
            FinishStopOutcome::Stopped(Some(51234))
        ));
        assert_eq!(state.pill_label(), "Go Live");
    }
}
