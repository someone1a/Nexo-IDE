use std::{
    fs,
    io::{Read, Seek, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use nexo_contracts::formatter::{FormatError, FormatLanguage};

use super::{ApprovedProvider, LineEnding, MAX_OUTPUT};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DIAGNOSTICS: usize = 64 * 1024;

pub(super) fn run(
    root: &Path,
    provider: &ApprovedProvider,
    language: FormatLanguage,
    ending: LineEnding,
    text: &str,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, FormatError> {
    let isolated = tempfile::tempdir_in(root)?;
    let mut input = tempfile::tempfile_in(isolated.path())?;
    input.write_all(text.as_bytes())?;
    input.rewind()?;
    let mut command = command_for(provider, language, ending, isolated.path())?;
    command
        .current_dir(isolated.path())
        .env_clear()
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if Path::new(command.get_program())
            .extension()
            .is_none_or(|extension| !extension.eq_ignore_ascii_case("exe"))
        {
            return Err(FormatError::UntrustedLocation);
        }
        command.creation_flags(CREATE_NO_WINDOW);
        // Node's Windows CSPRNG initialization needs the OS directory.
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(FormatError::Cancelled);
    }
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let outcome = (|| {
        let output = capture(stdout, MAX_OUTPUT)?;
        let diagnostic = capture(stderr, MAX_DIAGNOSTICS)?;
        let deadline = Instant::now() + TIMEOUT;
        let mut formatted = None;
        let mut stderr_done = false;
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(FormatError::Cancelled);
            }
            if formatted.is_none() {
                formatted = take_capture(&output)?;
            }
            if !stderr_done {
                stderr_done = take_capture(&diagnostic)?.is_some();
            }
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(FormatError::ProviderFailed(status.code()));
                }
                if stderr_done && let Some(bytes) = formatted.take() {
                    return Ok(bytes);
                }
            }
            if Instant::now() >= deadline {
                return Err(FormatError::Timeout);
            }
            thread::sleep(Duration::from_millis(10));
        }
    })();
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    outcome
}

fn capture(
    stream: impl Read + Send + 'static,
    max: usize,
) -> Result<mpsc::Receiver<Result<Vec<u8>, FormatError>>, FormatError> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("nexo-formatter-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let value = match stream.take((max + 1) as u64).read_to_end(&mut bytes) {
                Ok(n) if n > max => Err(FormatError::Limit),
                Ok(_) => Ok(bytes),
                Err(error) => Err(error.into()),
            };
            let _ = send.try_send(value);
        })?;
    Ok(receive)
}

fn take_capture(
    receive: &mpsc::Receiver<Result<Vec<u8>, FormatError>>,
) -> Result<Option<Vec<u8>>, FormatError> {
    match receive.try_recv() {
        Ok(value) => value.map(Some),
        Err(mpsc::TryRecvError::Empty) => Ok(None),
        Err(mpsc::TryRecvError::Disconnected) => Err(FormatError::InvalidOutput),
    }
}

fn command_for(
    provider: &ApprovedProvider,
    language: FormatLanguage,
    ending: LineEnding,
    isolated: &Path,
) -> Result<Command, FormatError> {
    let (name, parser) = match language {
        FormatLanguage::Html => ("input.html", "html"),
        FormatLanguage::Angular => ("input.component.html", "angular"),
        FormatLanguage::Css => ("input.css", "css"),
        FormatLanguage::JavaScript => ("input.js", "babel"),
        FormatLanguage::TypeScript => ("input.ts", "typescript"),
    };
    let ending = ending.cli_value();
    match provider {
        ApprovedProvider::Prettier { node, cli } => {
            let ignore = isolated.join("empty.ignore");
            fs::write(&ignore, "")?;
            let mut command = Command::new(node);
            command
                .arg(cli)
                .args(["--no-config", "--no-editorconfig", "--ignore-path"])
                .arg(ignore)
                .args([
                    "--stdin-filepath",
                    name,
                    "--parser",
                    parser,
                    "--end-of-line",
                    ending,
                ]);
            Ok(command)
        }
        ApprovedProvider::Biome { executable } => {
            let configuration = isolated.join("biome.json");
            fs::write(&configuration, r#"{"vcs":{"enabled":false}}"#)?;
            let mut command = Command::new(executable);
            command
                .args(["format", "--config-path"])
                .arg(configuration)
                .args([
                    "--use-editorconfig=false",
                    "--stdin-file-path",
                    name,
                    "--line-ending",
                    ending,
                ]);
            if language == FormatLanguage::Html {
                command.arg("--html-formatter-enabled=true");
            }
            Ok(command)
        }
    }
}
