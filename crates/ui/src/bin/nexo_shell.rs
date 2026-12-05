use nexo_ui::gpui_shell::{ShellOptions, run_shell};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    run_shell(ShellOptions::from_args(&args));
}
