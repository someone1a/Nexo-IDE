#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use nexo_contracts::terminal::*;
use nexo_terminal::DesktopTerminal;
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("nexo-terminal-{}-{time}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(12);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for terminal");
        thread::sleep(Duration::from_millis(25));
    }
}

fn open(service: &DesktopTerminal, path: &Path, shell: TerminalShell) -> TerminalId {
    let id = service
        .open(TerminalOpen {
            shell,
            working_directory: path.to_owned(),
            size: TerminalSize {
                rows: 25,
                columns: 100,
            },
        })
        .unwrap();
    wait(|| match service.state(id).unwrap() {
        TerminalState::Opening => false,
        TerminalState::Running => true,
        state => panic!("unexpected session state: {state:?}"),
    });
    id
}

fn command(service: &DesktopTerminal, id: TerminalId, command: &str) {
    service
        .input(id, TerminalInput::Text(command.to_owned()))
        .unwrap();
    service
        .input(
            id,
            TerminalInput::Key {
                key: TerminalKey::Enter,
                modifiers: TerminalModifiers::default(),
            },
        )
        .unwrap();
}

fn screen(
    service: &DesktopTerminal,
    events: &Receiver<TerminalEvent>,
    id: TerminalId,
) -> TerminalFrame {
    let mut request = 0;
    loop {
        request += 1;
        while events.try_recv().is_ok() {}
        service
            .snapshot(id, TerminalViewport::Screen, request)
            .unwrap();
        while let Ok(event) = events.recv_timeout(Duration::from_millis(100)) {
            if let TerminalEvent::Snapshot {
                id: source,
                request_id,
                frame,
            } = event
                && source == id
                && request_id == request
            {
                return frame;
            }
        }
        assert!(request < 20, "snapshot delivery timed out");
    }
}

fn find(service: &DesktopTerminal, events: &Receiver<TerminalEvent>, id: TerminalId, marker: &str) {
    wait(|| {
        screen(service, events, id).rows.iter().any(|row| {
            row.cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                .contains(marker)
        })
    });
}

#[test]
fn opens_only_on_demand_resizes_interrupts_and_runs_tools() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("package.json"),
        r#"{"private":true,"scripts":{"verify":"node ./verify.cjs"}}"#,
    )
    .unwrap();
    fs::write(
        fixture.0.join("verify.cjs"),
        "console.log('NEXO-'+'NPM-RUN');",
    )
    .unwrap();
    let service = DesktopTerminal::new();
    let events = service.take_events().unwrap();
    assert!(events.try_recv().is_err());
    let id = open(&service, &fixture.0, TerminalShell::PowerShell);
    service
        .resize(
            id,
            TerminalSize {
                rows: 30,
                columns: 120,
            },
        )
        .unwrap();
    command(
        &service,
        id,
        "if ([Console]::WindowWidth -eq 120 -and [Console]::WindowHeight -eq 30) { 'NEXO-' + 'SIZE' }",
    );
    find(&service, &events, id, "NEXO-SIZE");

    // A foreground process announces readiness before the ETX is sent.
    command(
        &service,
        id,
        "node -e \"console.log('NEXO-'+ 'BUSY');setInterval(()=>{},1000)\"",
    );
    find(&service, &events, id, "NEXO-BUSY");
    service
        .input(
            id,
            TerminalInput::Key {
                key: TerminalKey::Character('c'),
                modifiers: TerminalModifiers {
                    control: true,
                    ..TerminalModifiers::default()
                },
            },
        )
        .unwrap();
    thread::sleep(Duration::from_millis(500));
    command(&service, id, "'NEXO-' + 'INTERRUPTED'");
    find(&service, &events, id, "NEXO-INTERRUPTED");

    command(
        &service,
        id,
        "git --version; if ($LASTEXITCODE -eq 0) { 'NEXO-' + 'GIT' }",
    );
    find(&service, &events, id, "NEXO-GIT");
    command(
        &service,
        id,
        "npm.cmd --version; if ($LASTEXITCODE -eq 0) { 'NEXO-' + 'NPM' }",
    );
    find(&service, &events, id, "NEXO-NPM");
    command(&service, id, "npm.cmd run verify");
    find(&service, &events, id, "NEXO-NPM-RUN");
    command(
        &service,
        id,
        "$env:NG_CLI_ANALYTICS='false'; ng.cmd version; if ($LASTEXITCODE -eq 0) { 'NEXO-' + 'ANGULAR' }",
    );
    find(&service, &events, id, "NEXO-ANGULAR");
    command(
        &service,
        id,
        "ng.cmd new nexo-smoke --dry-run --skip-install --skip-git --defaults --style=css; if ($LASTEXITCODE -eq 0) { 'NEXO-' + 'SCAFFOLD' }",
    );
    find(&service, &events, id, "NEXO-SCAFFOLD");
    assert!(!fixture.0.join("nexo-smoke").exists());

    command(&service, id, "exit 0");
    wait(|| service.state(id) == Ok(TerminalState::Exited { code: Some(0) }));
    service.close(id).unwrap();
    service.close(id).unwrap();
    wait(|| service.state(id) == Ok(TerminalState::Closed));
}

#[test]
fn closes_descendants_under_continuous_output() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("worker.cjs"),
        r#"
const fs = require('node:fs');
const {spawn} = require('node:child_process');
const child = spawn(process.execPath, ['-e', 'setInterval(()=>{},1000)'], {stdio:'inherit'});
fs.writeFileSync('descendant.txt', String(child.pid));
setInterval(() => process.stdout.write('z'.repeat(2048) + '\n'), 2);
"#,
    )
    .unwrap();
    let service = DesktopTerminal::new();
    let _events = service.take_events().unwrap();
    let id = open(&service, &fixture.0, TerminalShell::PowerShell);
    command(&service, id, "node ./worker.cjs");
    let pids = fixture.0.join("descendant.txt");
    let mut pid = None;
    wait(|| {
        pid = fs::read_to_string(&pids)
            .ok()
            .and_then(|value| value.parse::<u32>().ok());
        pid.is_some()
    });
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid.unwrap()) };
    assert!(!process.is_null());
    assert_ne!(unsafe { WaitForSingleObject(process, 0) }, WAIT_OBJECT_0);

    service.shutdown().unwrap();
    wait(|| service.state(id) == Ok(TerminalState::Closed));
    let exited = unsafe { WaitForSingleObject(process, 0) };
    unsafe { CloseHandle(process) };
    assert_eq!(exited, WAIT_OBJECT_0);
}

#[test]
fn accepts_cmd_input_and_preserves_canonical_windows_cwd() {
    let fixture = Fixture::new();
    let service = DesktopTerminal::new();
    let events = service.take_events().unwrap();
    let canonical = fs::canonicalize(&fixture.0).unwrap();
    let id = open(&service, &canonical, TerminalShell::Cmd);
    command(&service, id, "set NEXO_TMP=CMD");
    command(&service, id, "echo NEXO-%NEXO_TMP%");
    find(&service, &events, id, "NEXO-CMD");
    command(&service, id, "echo cwd>nexo-cwd-test.txt");
    wait(|| fixture.0.join("nexo-cwd-test.txt").is_file());
    service.close(id).unwrap();
    wait(|| service.state(id) == Ok(TerminalState::Closed));
}

#[test]
fn concurrent_shells_keep_independent_state_and_lifetime() {
    let fixture = Fixture::new();
    let service = DesktopTerminal::new();
    let events = service.take_events().unwrap();
    let ps = open(&service, &fixture.0, TerminalShell::PowerShell);
    let cmd = open(&service, &fixture.0, TerminalShell::Cmd);
    assert_ne!(ps, cmd);
    command(&service, ps, "$env:NEXO_TAB='PS'; 'READY-' + $env:NEXO_TAB");
    command(&service, cmd, "set NEXO_TAB=CMD");
    command(&service, cmd, "echo READY-%NEXO_TAB%");
    find(&service, &events, cmd, "READY-CMD");
    find(&service, &events, ps, "READY-PS");
    service.close(cmd).unwrap();
    wait(|| service.state(cmd) == Ok(TerminalState::Closed));
    command(&service, ps, "'SURVIVED-' + $env:NEXO_TAB");
    find(&service, &events, ps, "SURVIVED-PS");
    service.shutdown().unwrap();
    wait(|| service.state(ps) == Ok(TerminalState::Closed));
}
