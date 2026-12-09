use crossbeam_channel::{Receiver, SendTimeoutError, Sender, bounded};
use nexo_contracts::terminal::{TerminalError, TerminalOpen, TerminalShell, TerminalSize};
use std::{
    ffi::{OsStr, c_void},
    io::{Read, Write},
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::{Console::*, JobObjects::*, Threading::*},
};

const CHUNK: usize = 4096;
const QUEUE: usize = 8;
const PAUSE: Duration = Duration::from_millis(20);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
type Result<T> = std::result::Result<T, TerminalError>;

pub(crate) struct Pty {
    console: Option<Console>,
    job: OwnedHandle,
    process: OwnedHandle,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    pub(crate) output: Receiver<Vec<u8>>,
    pub(crate) input: Option<Sender<Vec<u8>>>,
}

impl Pty {
    pub(crate) fn open(request: &TerminalOpen) -> Result<Self> {
        let cwd = std::path::absolute(&request.working_directory)
            .ok()
            .filter(|path| path.is_dir())
            .ok_or(TerminalError::InvalidWorkingDirectory)?;
        let (shell, flags) = shell_path(request.shell)?;
        let (conin, mut input) = pipe()?;
        let (mut output, conout) = pipe()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (output_tx, output_rx) = bounded(QUEUE);
        let read_stop = stop.clone();
        let reader = thread::Builder::new()
            .name("nexo-pty-read".into())
            .spawn(move || {
                let mut bytes = [0; CHUNK];
                while let Ok(count @ 1..) = output.read(&mut bytes) {
                    if read_stop.load(Ordering::Acquire) {
                        continue;
                    }
                    let mut chunk = bytes[..count].to_vec();
                    loop {
                        if read_stop.load(Ordering::Acquire) {
                            break;
                        }
                        match output_tx.send_timeout(chunk, PAUSE) {
                            Ok(()) => break,
                            Err(SendTimeoutError::Timeout(value)) => chunk = value,
                            Err(SendTimeoutError::Disconnected(_)) => return,
                        }
                    }
                }
            })
            .map_err(|_| TerminalError::ProcessFailed)?;

        let mut handle = 0;
        // ConPTY duplicates the handles. The host closes its copies immediately.
        let status = unsafe {
            CreatePseudoConsole(
                coord(request.size),
                conin.as_raw_handle(),
                conout.as_raw_handle(),
                0,
                &mut handle,
            )
        };
        drop((conin, conout));
        if status < 0 {
            let _ = reader.join();
            return Err(TerminalError::ProcessFailed);
        }
        let console = Console(handle);
        let child = create_job().and_then(|job| {
            spawn_shell(&console, &job, shell, flags, cwd).map(|process| (job, process))
        });
        let (job, process) = match child {
            Ok(child) => child,
            Err(error) => {
                stop.store(true, Ordering::Release);
                drop(console);
                let _ = reader.join();
                return Err(error);
            }
        };
        let (input_tx, input_rx) = bounded::<Vec<u8>>(QUEUE);
        let write_stop = stop.clone();
        let writer = thread::Builder::new()
            .name("nexo-pty-write".into())
            .spawn(move || {
                while let Ok(bytes) = input_rx.recv() {
                    if write_stop.load(Ordering::Acquire) || input.write_all(&bytes).is_err() {
                        break;
                    }
                }
            });
        let mut pty = Self {
            console: Some(console),
            job,
            process,
            stop,
            reader: Some(reader),
            writer: None,
            output: output_rx,
            input: Some(input_tx),
        };
        pty.writer = Some(writer.map_err(|_| TerminalError::ProcessFailed)?);
        Ok(pty)
    }

    pub(crate) fn resize(&self, size: TerminalSize) -> Result<()> {
        let console = self.console.as_ref().ok_or(TerminalError::ProcessFailed)?;
        (unsafe { ResizePseudoConsole(console.0, coord(size)) } >= 0)
            .then_some(())
            .ok_or(TerminalError::ProcessFailed)
    }

    pub(crate) fn exit_code(&self) -> Option<i32> {
        if unsafe { WaitForSingleObject(raw(&self.process), 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        (unsafe { GetExitCodeProcess(raw(&self.process), &mut code) } != 0).then_some(code as i32)
    }

    pub(crate) fn close(&mut self) -> bool {
        if self.console.is_none() {
            return true;
        }
        self.stop.store(true, Ordering::Release);
        self.input.take();
        unsafe { TerminateJobObject(raw(&self.job), 1) };
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        let empty = loop {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
            let ok = unsafe {
                QueryInformationJobObject(
                    raw(&self.job),
                    JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    null_mut(),
                )
            };
            if ok == 0 {
                break false;
            }
            if info.ActiveProcesses == 0 {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(PAUSE);
        };
        // The reader drains until ConPTY disconnects the pipe.
        drop(self.console.take());
        let reader = self
            .reader
            .take()
            .is_none_or(|worker| worker.join().is_ok());
        let writer = self
            .writer
            .take()
            .is_none_or(|worker| worker.join().is_ok());
        empty && reader && writer
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.close();
    }
}

struct Console(HPCON);
impl Drop for Console {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

struct AttributeList(Box<[usize]>);
impl AttributeList {
    fn new() -> Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(TerminalError::ProcessFailed);
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())].into_boxed_slice();
        if unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes)
        } == 0
        {
            return Err(TerminalError::ProcessFailed);
        }
        Ok(Self(storage))
    }
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
    fn add(&mut self, key: u32, data: *const c_void, size: usize) -> Result<()> {
        (unsafe {
            UpdateProcThreadAttribute(self.ptr(), 0, key as usize, data, size, null_mut(), null())
        } != 0)
            .then_some(())
            .ok_or(TerminalError::ProcessFailed)
    }
}
impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

fn spawn_shell(
    console: &Console,
    job: &OwnedHandle,
    shell: PathBuf,
    flags: &str,
    cwd: PathBuf,
) -> Result<OwnedHandle> {
    let jobs = [raw(job)];
    let mut attributes = AttributeList::new()?;
    attributes.add(
        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        console.0 as *const c_void,
        size_of::<HPCON>(),
    )?;
    // The shell and all of its future descendants belong to the job at creation.
    attributes.add(
        PROC_THREAD_ATTRIBUTE_JOB_LIST,
        jobs.as_ptr().cast(),
        size_of::<HANDLE>(),
    )?;
    let mut command = wide(format!("\"{}\" {flags}", shell.display()));
    let executable = wide(shell);
    let mut directory = wide(cwd);
    // Command Prompt treats the verbatim drive prefix as UNC. The workspace
    // service supplies canonical paths, so simplify ordinary drive paths.
    if directory.len() < 264
        && directory.starts_with(&[92, 92, 63, 92])
        && directory.get(5..7) == Some(&[58, 92])
    {
        directory.drain(..4);
    }
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = attributes.ptr();
    let mut process: PROCESS_INFORMATION = unsafe { zeroed() };
    if unsafe {
        CreateProcessW(
            executable.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            null(),
            directory.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        )
    } == 0
    {
        return Err(TerminalError::ProcessFailed);
    }
    drop(unsafe { OwnedHandle::from_raw_handle(process.hThread) });
    Ok(unsafe { OwnedHandle::from_raw_handle(process.hProcess) })
}

fn create_job() -> Result<OwnedHandle> {
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() {
        return Err(TerminalError::ProcessFailed);
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(TerminalError::ProcessFailed);
    }
    Ok(job)
}

fn shell_path(shell: TerminalShell) -> Result<(PathBuf, &'static str)> {
    let root = std::env::var_os("SystemRoot").ok_or(TerminalError::ShellNotFound)?;
    let (suffix, flags) = match shell {
        TerminalShell::PowerShell => (
            "System32\\WindowsPowerShell\\v1.0\\powershell.exe",
            "-NoLogo -NoProfile",
        ),
        TerminalShell::Cmd => ("System32\\cmd.exe", "/D /Q"),
        TerminalShell::Bash | TerminalShell::Zsh => return Err(TerminalError::UnsupportedPlatform),
    };
    let path = PathBuf::from(root).join(suffix);
    path.is_file()
        .then_some((path, flags))
        .ok_or(TerminalError::ShellNotFound)
}

fn pipe() -> Result<(miow::pipe::AnonRead, miow::pipe::AnonWrite)> {
    miow::pipe::anonymous(0).map_err(|_| TerminalError::ProcessFailed)
}
fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle()
}
fn coord(size: TerminalSize) -> COORD {
    COORD {
        X: size.columns as i16,
        Y: size.rows as i16,
    }
}
fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}
