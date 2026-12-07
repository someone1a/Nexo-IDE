#![cfg_attr(
    all(feature = "desktop", target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(all(feature = "desktop", target_os = "windows"))]
fn main() -> std::process::ExitCode {
    use std::path::PathBuf;

    use nexo_ui::gpui_shell::{ShellOptions, run_shell_with_config};

    let mut args = std::env::args_os().skip(1);
    let mut root = None;
    let mut state_dir = std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("Nexo IDE").join("sessions"));
    let mut options = ShellOptions::default();
    while let Some(flag) = args.next() {
        let slot = match flag.to_str() {
            Some("--workspace") => &mut root,
            Some("--state-dir") => &mut state_dir,
            Some("--log-file") => &mut options.log_file,
            Some("--help") => {
                println!(
                    "nexo-app [--workspace <carpeta>] [--state-dir <carpeta>] [--log-file <archivo>]"
                );
                return std::process::ExitCode::SUCCESS;
            }
            Some("--version") => {
                println!("Nexo IDE Developer Preview {}", env!("CARGO_PKG_VERSION"));
                return std::process::ExitCode::SUCCESS;
            }
            _ => {
                return startup_error(&format!(
                    "Argumento desconocido: {}",
                    flag.to_string_lossy()
                ));
            }
        };
        let Some(value) = args.next() else {
            return startup_error(&format!("Falta un valor para {}", flag.to_string_lossy()));
        };
        *slot = Some(PathBuf::from(value));
    }

    let Some(state_dir) = state_dir else {
        return startup_error("Define LOCALAPPDATA o indica --state-dir.");
    };
    #[cfg(not(debug_assertions))]
    if let Err(error) = production_diagnostics::initialize(&mut options.log_file, &state_dir) {
        return startup_error(&format!(
            "No se pudo inicializar el registro de arranque: {error}"
        ));
    }
    run_shell_with_config(nexo_app::desktop::production_config(
        root.as_deref(),
        state_dir,
        options,
    ));
    std::process::ExitCode::SUCCESS
}

#[cfg(all(feature = "desktop", target_os = "windows"))]
fn startup_error(message: &str) -> std::process::ExitCode {
    eprintln!("{message}");
    #[cfg(not(debug_assertions))]
    production_diagnostics::report(message, &production_diagnostics::default_log(), true);
    std::process::ExitCode::FAILURE
}

#[cfg(all(feature = "desktop", target_os = "windows", not(debug_assertions)))]
mod production_diagnostics {
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};

    pub fn default_log() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join("Nexo IDE").join("logs"))
            .map(|dir| dir.join("editor.log"))
    }

    pub fn initialize(log: &mut Option<PathBuf>, state_dir: &Path) -> io::Result<()> {
        let path = log.get_or_insert_with(|| {
            default_log().unwrap_or_else(|| state_dir.join("logs").join("editor.log"))
        });
        append(path, "Iniciando Nexo IDE Developer Preview")?;
        let path = Some(path.clone());
        let main_thread = std::thread::current().id();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            report(
                &info.to_string(),
                &path,
                std::thread::current().id() == main_thread,
            );
            previous(info);
        }));
        Ok(())
    }

    pub fn report(message: &str, path: &Option<PathBuf>, dialog: bool) {
        let saved = path.as_deref().filter(|path| append(path, message).is_ok());
        if dialog {
            let detail = match saved {
                Some(path) => format!("Registro: {}", path.display()),
                None => "No se pudo escribir el registro local.".into(),
            };
            show_error(&format!("{message}\n\n{detail}"));
        }
    }

    fn append(path: &Path, message: &str) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        writeln!(
            OpenOptions::new().create(true).append(true).open(path)?,
            "{message}"
        )
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
    }

    fn show_error(message: &str) {
        let text: Vec<u16> = message
            .encode_utf16()
            .map(|unit| if unit == 0 { 32 } else { unit })
            .chain([0])
            .collect();
        let title: Vec<u16> = "Nexo IDE Developer Preview"
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: both strings are terminated and live for the synchronous call.
        unsafe { MessageBoxW(0, text.as_ptr(), title.as_ptr(), 0x10) };
    }
}

#[cfg(not(all(feature = "desktop", target_os = "windows")))]
fn main() {
    println!("Nexo IDE {}", env!("CARGO_PKG_VERSION"));
}
