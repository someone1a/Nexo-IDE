<div align="center">

![Logotipo de Nexo IDE](assets/logo.png)   
# Nexo IDE
**English** | [Español 🇦🇷](README.es.md)

**A native code editor built in Rust.**

*No Electron. No Chromium. Just code.*

![Rust](https://img.shields.io/badge/Rust-000000?style=flat-square&logo=rust&logoColor=white)
![GPUI](https://img.shields.io/badge/UI-GPUI-00B8D4?style=flat-square)
![Platform](https://img.shields.io/badge/Platform-Windows%20first-0078D4?style=flat-square)
![Status](https://img.shields.io/badge/Status-Early%20development-8A63FF?style=flat-square)

[Vision](#vision) · [Development status](#development-status) · [Roadmap](#roadmap) · [Getting started](#getting-started) · [Contributing](#contributing)

Built in Argentina 🇦🇷

</div>

## Vision

Nexo IDE is an independently developed code editor that aims to deliver a fast, lightweight, extensible desktop development environment without bundling a browser engine.

Inspired by the familiar workflow of modern IDEs, Nexo is being built from the ground up with a Rust application core and a native graphical interface. It is not a fork of Visual Studio Code and is not affiliated with Microsoft or Zed Industries.

Our goal is to make a development environment that feels responsive, respects system resources, and gives developers control over their tools.

### Design principles

- **Native by design:** no Electron, Chromium or embedded WebView as the foundation of the UI.
- **Rust first:** application code and UI written in Rust; external development tools may use other languages.
- **Performance matters:** incremental work, bounded background services and measured resource usage.
- **Modular architecture:** a reusable editor core separated from rendering and interaction.
- **Accessible by design:** keyboard navigation, high-contrast themes and DPI-aware layouts.
- **Open development:** transparent decisions, reproducible tests and documented third-party attribution.

## Development status

> **Early development — not ready for daily use.** There is no stable public release yet. The native UI proof of concept is not the complete editor.

| Milestone | Status |
| --- | --- |
| Rust workspace and development infrastructure | Implemented |
| Typed core/UI service contracts | Implemented |
| Visual design and accessibility specification | Implemented |
| GPUI proof of concept on Windows x64 (MSVC) | Technically approved; integration closure pending |
| Native window, Unicode input, 125% DPI and Direct3D 11.1 | Verified in the proof of concept |
| Full editor shell, editing engine and workspace integration | Planned |
| Linux and macOS support | Planned; not yet verified |

The Windows proof of concept has passed build and lint checks. Its results do not establish the performance, accessibility or stability of the finished IDE.

See the [task index](docs/tasks/INDEX.md) and [development evidence](docs/evidence/) for the latest recorded progress.

## Roadmap

| Phase | Planned scope |
| --- | --- |
| 0 — Foundations | Workspace, contracts, native UI feasibility and build integration |
| 1 — MVP | Open folders and files, edit text, tabs, save and undo/redo |
| 2 — Professional editing | Syntax highlighting, search, themes, split views and command palette |
| 3 — Developer tools | Integrated terminal, Git and Language Server Protocol (LSP) |
| 4 — AI integration | Agent adapters, permissions and reviewable code changes |
| 5 — Advanced IDE | Remote SSH, Debug Adapter Protocol (DAP) and WebAssembly extensions |
| 6 — Distribution | Installers, cross-platform validation, updates and performance testing |

The roadmap is subject to technical validation and may change. Compatibility with existing VS Code extensions is not part of the MVP.

## Architecture

```mermaid
flowchart TD
    APP[Application composition] --> UI[Native UI / GPUI]
    APP --> CORE[Core services]
    UI --> CONTRACTS[Typed Rust contracts]
    CORE --> CONTRACTS
    CORE --> EDITOR[Editor and workspace]
    CORE --> TOOLS[LSP / Git / Terminal]
    CORE --> ADVANCED[AI / SSH / Extensions]
```

The diagram describes the intended architecture, not a claim that all modules are already implemented. Core services must remain independent of the graphical framework. Blocking operations should run outside the UI thread.

| Component | Technology / direction |
| --- | --- |
| Application and UI | Rust |
| Native graphical framework | GPUI 0.2.2 (Windows proof of concept) |
| Text storage | Ropey (planned) |
| Syntax highlighting | Tree-sitter (planned) |
| Async services | Tokio (candidate) |
| Language intelligence | LSP (planned) |
| Debugging | DAP (planned) |
| Extensions | WebAssembly / Wasmtime (candidate) |

Read the [architecture documentation](docs/architecture.md) and [core contracts](docs/contracts/README.md) for details.

## Performance goals

These are engineering targets, **not published benchmark results**:

| Metric | Initial target |
| --- | --- |
| Idle editor memory (excluding external services) | 60–120 MB |
| Startup time | Under 1 second |
| Idle CPU usage | Under 1% on the reference machine |
| Bundled browser engine instances | 0 |

Performance will be evaluated on reproducible workloads with hardware, build profile and measurement method documented. Language servers, terminals and AI tools will be measured separately where appropriate.

## Getting started

### Prerequisites (Windows)

- Windows 11 x64 (initial development and testing platform).
- [Rust stable via rustup](https://rustup.rs/) with the MSVC toolchain.
- Visual Studio Build Tools with Desktop development with C++ and a Windows SDK.
- [Git](https://git-scm.com/).
- PowerShell 7.5 or newer for the repository's coordination scripts.

From PowerShell, configure Rust:

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
rustup default stable-x86_64-pc-windows-msvc
rustup component add rustfmt clippy
```

### Build from source

Clone this repository using its GitHub **Code** menu, then open a terminal in the repository root.

```powershell
cargo build --workspace --locked
cargo run --locked -p nexo-app
```

The application entry point may still print a version message rather than launch a complete GUI while the native prototype is being integrated.

### Development checks

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked --all-targets
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
```

## How Nexo is being built

Nexo is an experiment in human-directed, multi-agent software development. OpenAI Codex focuses on the core, architecture and integration; Google Antigravity focuses on native UI and interaction. Both agents use a shared repository, task dependencies, cooperative file reservations, independent reviews and recorded test evidence.

AI-assisted development does not replace technical validation or human responsibility for the project.

See [AGENTS.md](AGENTS.md) and the [coordination protocol](docs/coordination.md) before editing the repository. The coordination protocol supersedes older worktree instructions in the original plan.

## Contributing

Feedback, bug reports and constructive technical discussions are welcome. As the project matures, contributions to Rust code, accessibility, testing, documentation and cross-platform support will be especially useful.

Before proposing a change:

1. Review the [task index](docs/tasks/INDEX.md) and existing issues to avoid duplicating work.
2. Open an issue or discussion to coordinate substantial architectural changes, where enabled.
3. Keep changes focused, follow the repository's coordination rules and include relevant tests.
4. Document the origin and license of any adapted external code.
5. Include reproducible evidence for performance claims.

## License

Nexo IDE is intended to be an open-source project. The final license for the original project code is pending confirmation by the maintainer. Until a project-wide license is published, public source availability alone does not grant general permission to reuse or redistribute that code.

The GPUI proof of concept includes code adapted from GPUI 0.2.2's `examples/input.rs`, attributed to Zed Industries, Inc. The corresponding Apache 2.0 license is preserved in [crates/ui/LICENSE-APACHE](crates/ui/LICENSE-APACHE). Third-party components retain their respective licenses.

## Community

Follow development through this GitHub repository. Instagram and TikTok devlogs are planned; official account links will be added once available.

If the idea of a native, lightweight Rust IDE interests you, consider starring the repository and following its progress.

---

<div align="center">

**Nexo IDE — Native by design.**

Made with Rust, curiosity and a commitment to building better developer tools.

</div>
