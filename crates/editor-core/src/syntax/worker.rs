//! Bounded request queue for a document-owned syntax worker.

use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

use ropey::Rope;

use super::{Edit, Syntax, SyntaxDocument, SyntaxError, Version, VisibleCaptures};

#[derive(Debug)]
pub struct OwnedEdit {
    pub bytes: Range<usize>,
    pub replacement: String,
}

#[derive(Debug)]
pub enum Request {
    Edit {
        base: Version,
        next_revision: u64,
        edits: Vec<OwnedEdit>,
    },
    Snapshot {
        version: Version,
        rope: Rope,
    },
    Viewport {
        version: Version,
        bytes: Range<usize>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Response {
    Updated(Version),
    Captures(VisibleCaptures),
}

pub type Ticket = Receiver<Result<Response, SyntaxError>>;

struct Job {
    request: Request,
    reply: SyncSender<Result<Response, SyntaxError>>,
}

pub struct SyntaxWorker {
    tx: SyncSender<Job>,
    thread: Option<JoinHandle<()>>,
    closed: Arc<AtomicBool>,
}

impl Drop for SyntaxWorker {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

impl SyntaxWorker {
    /// A Rope snapshot shares text with the editor. Parsing begins on the worker.
    pub fn spawn(
        syntax: Syntax,
        version: Version,
        rope: Rope,
        queue_capacity: usize,
    ) -> io::Result<(Self, Ticket)> {
        if !(1..=32).contains(&queue_capacity) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "syntax queue must hold 1–32 jobs",
            ));
        }
        let (tx, rx) = mpsc::sync_channel::<Job>(queue_capacity);
        let (ready_tx, ready) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let worker_closed = Arc::clone(&closed);
        let thread = thread::Builder::new()
            .name("nexo-syntax".into())
            .spawn(move || {
                let mut document = match SyntaxDocument::from_rope(syntax, version, rope) {
                    Ok(document) => document,
                    Err(error) => {
                        let _ = ready_tx.try_send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.try_send(Ok(Response::Updated(version)));
                drop(ready_tx);
                for Job { request, reply } in rx {
                    if worker_closed.load(Ordering::Acquire) {
                        break;
                    }
                    // Dropping a ticket skips delivery without blocking the worker.
                    let _ = reply.try_send(execute(&mut document, request));
                }
            })?;
        Ok((
            Self {
                tx,
                thread: Some(thread),
                closed,
            },
            ready,
        ))
    }

    /// Never blocks the producer. A full queue returns ownership of the request.
    pub fn try_submit(&self, request: Request) -> Result<Ticket, TrySendError<Request>> {
        let (reply, ticket) = mpsc::sync_channel(1);
        match self.tx.try_send(Job { request, reply }) {
            Ok(()) => Ok(ticket),
            Err(TrySendError::Full(job)) => Err(TrySendError::Full(job.request)),
            Err(TrySendError::Disconnected(job)) => Err(TrySendError::Disconnected(job.request)),
        }
    }

    /// Optional join for tests or a background coordinator. Do not join on GPUI's thread.
    pub fn shutdown(mut self) -> thread::Result<()> {
        let thread = self.thread.take().expect("worker thread is owned");
        drop(self);
        thread.join()
    }
}

fn execute(document: &mut SyntaxDocument, request: Request) -> Result<Response, SyntaxError> {
    match request {
        Request::Edit {
            base,
            next_revision,
            edits,
        } => {
            document.expect(base)?;
            let expected = base
                .revision
                .checked_add(u64::from(!edits.is_empty()))
                .ok_or(SyntaxError::RevisionOverflow)?;
            if next_revision != expected {
                return Err(SyntaxError::RevisionGap {
                    expected,
                    received: next_revision,
                });
            }
            let edits: Vec<_> = edits
                .iter()
                .map(|edit| Edit {
                    bytes: edit.bytes.clone(),
                    replacement: &edit.replacement,
                })
                .collect();
            document.apply(base, &edits).map(Response::Updated)
        }
        Request::Snapshot { version, rope } => {
            document.replace_rope(version, rope)?;
            Ok(Response::Updated(version))
        }
        Request::Viewport { version, bytes } => {
            document.captures(version, bytes).map(Response::Captures)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn background_worker_rejects_a_gap_and_resynchronizes_from_a_rope_snapshot() {
        let initial = Version {
            document: 4,
            generation: 9,
            revision: 0,
        };
        let (worker, ready) =
            SyntaxWorker::spawn(Syntax::Json, initial, Rope::from_str("[0]"), 2).unwrap();
        let timeout = Duration::from_secs(5);
        assert_eq!(
            ready.recv_timeout(timeout).unwrap(),
            Ok(Response::Updated(initial))
        );
        let ticket = worker
            .try_submit(Request::Edit {
                base: initial,
                next_revision: 2,
                edits: vec![OwnedEdit {
                    bytes: 1..2,
                    replacement: "42".into(),
                }],
            })
            .unwrap();
        assert_eq!(
            ticket.recv_timeout(timeout).unwrap(),
            Err(SyntaxError::RevisionGap {
                expected: 1,
                received: 2
            })
        );
        let recovered = Version {
            revision: 2,
            ..initial
        };
        let ticket = worker
            .try_submit(Request::Snapshot {
                version: recovered,
                rope: Rope::from_str("[42]"),
            })
            .unwrap();
        assert_eq!(
            ticket.recv_timeout(timeout).unwrap(),
            Ok(Response::Updated(recovered))
        );
        let outdated = worker
            .try_submit(Request::Viewport {
                version: initial,
                bytes: 0..3,
            })
            .unwrap();
        assert_eq!(
            outdated.recv_timeout(timeout).unwrap(),
            Err(SyntaxError::Stale { actual: recovered })
        );
        let current = worker
            .try_submit(Request::Viewport {
                version: recovered,
                bytes: 1..3,
            })
            .unwrap();
        let Response::Captures(result) = current.recv_timeout(timeout).unwrap().unwrap() else {
            panic!("expected captures");
        };
        assert_eq!(result.version, recovered);
        assert_eq!(result.spans[0].category, "number");
        worker.shutdown().unwrap();
    }

    #[test]
    fn full_queue_returns_request_without_waiting_for_a_consumer() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let worker = SyntaxWorker {
            tx,
            thread: Some(thread::spawn(|| {})),
            closed: Arc::new(AtomicBool::new(false)),
        };
        let version = Version {
            document: 1,
            generation: 1,
            revision: 1,
        };
        worker
            .try_submit(Request::Viewport {
                version,
                bytes: 1..2,
            })
            .unwrap();
        assert!(
            matches!(worker.try_submit(Request::Viewport { version, bytes: 2..3 }),
            Err(TrySendError::Full(Request::Viewport { bytes, .. })) if bytes == (2..3))
        );
        worker.shutdown().unwrap();
    }
}
