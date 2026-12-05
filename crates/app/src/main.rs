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
            _ => {
                eprintln!("Argumento desconocido: {}", flag.to_string_lossy());
                return std::process::ExitCode::FAILURE;
            }
        };
        let Some(value) = args.next() else {
            eprintln!("Falta un valor para {}", flag.to_string_lossy());
            return std::process::ExitCode::FAILURE;
        };
        *slot = Some(PathBuf::from(value));
    }

    let Some(state_dir) = state_dir else {
        eprintln!("Define LOCALAPPDATA o indica --state-dir.");
        return std::process::ExitCode::FAILURE;
    };
    run_shell_with_config(nexo_app::desktop::production_config(
        root.as_deref(),
        state_dir,
        options,
    ));
    std::process::ExitCode::SUCCESS
}

#[cfg(not(all(feature = "desktop", target_os = "windows")))]
fn main() {
    println!("Nexo IDE {}", env!("CARGO_PKG_VERSION"));
}
