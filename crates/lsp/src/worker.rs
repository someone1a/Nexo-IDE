//! Owns one explicitly configured server profile for one workspace.
use crate::{
    Feature,
    editor::{Diagnostics, Results, Snapshot, Version},
    invalid,
    stdio::{Profile, Server},
};
use std::{
    collections::HashMap,
    io::{self, ErrorKind},
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const QUEUE: usize = 8;
static GENERATION: AtomicU64 = AtomicU64::new(1);

pub enum Language {
    TypeScript,
    Html,
    Css,
    Angular {
        typescript: PathBuf,
        angular: PathBuf,
    },
}

pub struct Config {
    pub node: PathBuf,
    pub script: PathBuf,
    pub workspace: PathBuf,
    pub language: Language,
}

pub struct Document {
    pub id: u64,
    pub revision: u64,
    pub path: PathBuf,
    pub text: String,
}

pub enum Operation {
    Query {
        serial: u64,
        feature: Feature,
        prefix: Range<usize>,
    },
    Diagnostics,
}

#[derive(Debug)]
pub enum Output {
    Query { version: Version, results: Results },
    Diagnostics(Diagnostics),
}

/// One reply per submission. Cancel or drop the ticket on caret movement,
/// editing or a workspace change. Also compare the returned version before use.
pub struct Ticket {
    cancelled: Arc<AtomicBool>,
    reply: Receiver<io::Result<Output>>,
}

impl Ticket {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn try_result(&self) -> Result<io::Result<Output>, TryRecvError> {
        let reply = self.reply.try_recv()?;
        if self.cancelled.load(Ordering::Acquire) {
            return Ok(Err(ErrorKind::Interrupted.into()));
        }
        Ok(reply)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum Command {
    Work {
        document: Document,
        operation: Operation,
        cancelled: Arc<AtomicBool>,
        reply: SyncSender<io::Result<Output>>,
    },
    Close(u64),
}

pub struct Worker {
    commands: Option<SyncSender<Command>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Worker {
    /// Starts a thread. A server process starts only on the first live request.
    pub fn spawn(config: Config) -> io::Result<Self> {
        let (commands, receiver) = mpsc::sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::Builder::new()
            .name("nexo-lsp".into())
            .spawn(move || run(&config, &stopped, receiver))?;
        Ok(Self {
            commands: Some(commands),
            stop,
            thread: Some(thread),
        })
    }

    /// Never waits for a server or for space in the queue.
    pub fn submit(&self, document: Document, operation: Operation) -> io::Result<Ticket> {
        if document.text.len() > crate::stdio::MAX_TEXT
            || document.path.as_os_str().as_encoded_bytes().len() > 4096
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(Command::Work {
            document,
            operation,
            cancelled: cancelled.clone(),
            reply,
        })?;
        Ok(Ticket {
            cancelled,
            reply: receiver,
        })
    }

    pub fn close_document(&self, id: u64) -> io::Result<()> {
        self.send(Command::Close(id))
    }

    fn send(&self, command: Command) -> io::Result<()> {
        self.commands
            .as_ref()
            .ok_or(ErrorKind::BrokenPipe)?
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => ErrorKind::WouldBlock.into(),
                TrySendError::Disconnected(_) => ErrorKind::BrokenPipe.into(),
            })
    }

    /// Request stop on workspace switch. Pending tickets disconnect or finish
    /// with Interrupted. Drop also requests stop without waiting on the UI.
    pub fn cancel(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.commands.take();
    }

    /// Wait for cleanup from a background thread.
    pub fn shutdown(mut self) -> io::Result<()> {
        self.cancel();
        self.thread
            .take()
            .expect("worker thread")
            .join()
            .map_err(|_| io::Error::other("LSP worker panicked"))?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Open {
    path: PathBuf,
    uri: String,
    version: Version,
    text: String,
}

struct Session<'a> {
    server: Server<'a>,
    generation: u64,
    documents: HashMap<u64, Open>,
}

impl<'a> Session<'a> {
    fn start(config: &'a Config, cancelled: &dyn Fn() -> bool) -> io::Result<Self> {
        let profile = match &config.language {
            Language::TypeScript => Profile::TypeScript,
            Language::Html => Profile::Html,
            Language::Css => Profile::Css,
            Language::Angular {
                typescript,
                angular,
            } => Profile::Angular {
                typescript,
                angular,
            },
        };
        let generation = GENERATION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| io::Error::other("LSP generations exhausted"))?;
        Ok(Self {
            server: Server::start_interruptible(
                &config.node,
                &config.script,
                &config.workspace,
                profile,
                cancelled,
            )?,
            generation,
            documents: HashMap::new(),
        })
    }

    fn sync(&mut self, document: Document) -> io::Result<()> {
        if let Some(current) = self.documents.get_mut(&document.id) {
            if document.path != current.path
                || document.revision < current.version.revision
                || (document.revision == current.version.revision && document.text != current.text)
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            current.version.lsp =
                self.server
                    .sync_snapshot(&current.uri, current.version.lsp, &document.text)?;
            current.version.revision = document.revision;
            current.text = document.text;
        } else {
            let uri = self.server.open(&document.path, &document.text)?;
            self.documents.insert(
                document.id,
                Open {
                    path: document.path,
                    uri,
                    version: Version {
                        generation: self.generation,
                        document: document.id,
                        revision: document.revision,
                        lsp: 1,
                    },
                    text: document.text,
                },
            );
        }
        Ok(())
    }

    fn process(
        &mut self,
        document: Document,
        operation: Operation,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Output> {
        let id = document.id;
        self.sync(document)?;
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        let current = &self.documents[&id];
        let source =
            Snapshot::new(current.version, &current.uri, &current.text).ok_or_else(invalid)?;
        match operation {
            Operation::Query {
                serial,
                feature,
                prefix,
            } => {
                let ticket = source
                    .request(serial, feature, prefix)
                    .ok_or_else(invalid)?;
                let targets: Vec<_> = if feature == Feature::Definition {
                    self.documents
                        .values()
                        .filter_map(|doc| Snapshot::new(doc.version, &doc.uri, &doc.text))
                        .collect()
                } else {
                    Vec::new()
                };
                let open: Vec<_> = targets.iter().collect();
                let response =
                    ticket.query_interruptible(&mut self.server, &source, &open, cancelled)?;
                Ok(Output::Query {
                    version: current.version,
                    results: response.take(Some(&ticket)).ok_or_else(invalid)?,
                })
            }
            Operation::Diagnostics => {
                let publication = self.server.diagnostics_interruptible(
                    &current.uri,
                    current.version.lsp,
                    Instant::now() + Duration::from_secs(2),
                    cancelled,
                )?;
                Ok(Output::Diagnostics(
                    source.diagnostics(publication).ok_or_else(invalid)?,
                ))
            }
        }
    }
}

fn run(config: &Config, stop: &AtomicBool, receiver: Receiver<Command>) -> io::Result<()> {
    let mut session = None;
    while let Ok(command) = receiver.recv() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        match command {
            Command::Work {
                document,
                operation,
                cancelled,
                reply,
            } => {
                let interrupted =
                    || stop.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire);
                let result = (|| {
                    if interrupted() {
                        return Err(ErrorKind::Interrupted.into());
                    }
                    if session.is_none() {
                        session = Some(Session::start(config, &interrupted)?);
                    }
                    session
                        .as_mut()
                        .unwrap()
                        .process(document, operation, &interrupted)
                })();
                if session.as_ref().is_some_and(|s| !s.server.running())
                    || matches!(&result, Err(e) if e.kind() == ErrorKind::BrokenPipe)
                {
                    session = None;
                }
                let _ = reply.try_send(if interrupted() {
                    Err(ErrorKind::Interrupted.into())
                } else {
                    result
                });
            }
            Command::Close(id) => {
                if let Some(active) = session.as_mut()
                    && let Some(doc) = active.documents.remove(&id)
                    && active.server.close(&doc.uri).is_err()
                {
                    session = None;
                }
            }
        }
    }
    session.map_or(Ok(()), |active| active.server.shutdown())
}
