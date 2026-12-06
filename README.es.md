<div align="center">

![Logotipo de Nexo IDE](assets/logo.png)

# Nexo IDE

[English](README.md) | **Español 🇦🇷**

**Un editor de código nativo desarrollado en Rust.**

*Sin Electron. Sin Chromium. Solo código.*

![Rust](https://img.shields.io/badge/Rust-000000?style=flat-square&logo=rust&logoColor=white)
![GPUI](https://img.shields.io/badge/UI-GPUI-00B8D4?style=flat-square)
![Plataforma](https://img.shields.io/badge/Plataforma-Windows%20primero-0078D4?style=flat-square)
![Estado](https://img.shields.io/badge/Estado-Desarrollo%20temprano-8A63FF?style=flat-square)

[Visión](#visión) · [Estado del desarrollo](#estado-del-desarrollo) · [Hoja de ruta](#hoja-de-ruta) · [Primeros pasos](#primeros-pasos) · [Contribuciones](#contribuciones)

Desarrollado en Argentina 🇦🇷

</div>

## Visión

Nexo IDE es un editor de código de desarrollo independiente cuyo objetivo es ofrecer un entorno de desarrollo de escritorio rápido, liviano y extensible, sin incorporar un motor de navegador.

Inspirado en el flujo de trabajo habitual de los IDE modernos, Nexo se está construyendo desde cero con un núcleo de aplicación en Rust y una interfaz gráfica nativa. No es un fork de Visual Studio Code ni está afiliado a Microsoft o Zed Industries.

Nuestro objetivo es crear un entorno de desarrollo ágil, que respete los recursos del sistema y permita a los desarrolladores mantener el control sobre sus herramientas.

### Principios de diseño

- **Nativo por diseño:** sin Electron, Chromium ni WebView integrado como base de la interfaz.
- **Rust como prioridad:** código de la aplicación e interfaz escritos en Rust; las herramientas de desarrollo externas pueden utilizar otros lenguajes.
- **El rendimiento importa:** trabajo incremental, servicios en segundo plano con límites definidos y uso de recursos medido.
- **Arquitectura modular:** un núcleo de edición reutilizable, separado de la renderización y la interacción.
- **Accesible por diseño:** navegación mediante teclado, temas de alto contraste y diseños adaptados al escalado DPI.
- **Desarrollo abierto:** decisiones transparentes, pruebas reproducibles y atribución documentada de componentes de terceros.

## Estado del desarrollo

> **Desarrollo temprano: todavía no está listo para el uso diario.** Aún no existe una versión pública estable. La prueba de concepto de la interfaz nativa no constituye el editor completo.

| Hito | Estado |
| --- | --- |
| Workspace de Rust e infraestructura de desarrollo | Implementado |
| Contratos tipados de servicios entre el núcleo y la interfaz | Implementado |
| Especificación de diseño visual y accesibilidad | Implementado |
| Prueba de concepto de GPUI en Windows x64 (MSVC) | Aprobada técnicamente; cierre de integración pendiente |
| Ventana nativa, entrada Unicode, DPI al 125 % y Direct3D 11.1 | Verificado en la prueba de concepto |
| Interfaz completa del editor, motor de edición e integración del espacio de trabajo | Planificado |
| Compatibilidad con Linux y macOS | Planificada; aún no verificada |

La prueba de concepto para Windows ha superado las comprobaciones de compilación y análisis estático. Sus resultados no demuestran el rendimiento, la accesibilidad ni la estabilidad del IDE terminado.

Consultá el [índice de tareas](docs/tasks/INDEX.md) y las [evidencias de desarrollo](docs/evidence/) para conocer los últimos avances registrados.

## Hoja de ruta

| Fase | Alcance previsto |
| --- | --- |
| 0 — Fundamentos | Workspace, contratos, viabilidad de la interfaz nativa e integración de compilación |
| 1 — MVP | Abrir carpetas y archivos, editar texto, pestañas, guardar, deshacer y rehacer |
| 2 — Edición profesional | Resaltado de sintaxis, búsqueda, temas, vistas divididas y paleta de comandos |
| 3 — Herramientas de desarrollo | Terminal integrada, Git y Language Server Protocol (LSP) |
| 4 — Integración de IA | Adaptadores de agentes, permisos y cambios de código sujetos a revisión |
| 5 — IDE avanzado | SSH remoto, Debug Adapter Protocol (DAP) y extensiones WebAssembly |
| 6 — Distribución | Instaladores, validación multiplataforma, actualizaciones y pruebas de rendimiento |

La hoja de ruta está sujeta a validación técnica y puede cambiar. La compatibilidad con las extensiones existentes de VS Code no forma parte del MVP.

## Arquitectura

```mermaid
flowchart TD
    APP[Composición de la aplicación] --> UI[Interfaz nativa / GPUI]
    APP --> CORE[Servicios del núcleo]
    UI --> CONTRACTS[Contratos tipados en Rust]
    CORE --> CONTRACTS
    CORE --> EDITOR[Editor y espacio de trabajo]
    CORE --> TOOLS[LSP / Git / Terminal]
    CORE --> ADVANCED[IA / SSH / Extensiones]
```

El diagrama describe la arquitectura prevista, no implica que todos los módulos estén implementados. Los servicios del núcleo deben mantenerse independientes del framework gráfico. Las operaciones bloqueantes deben ejecutarse fuera del hilo de la interfaz.

| Componente | Tecnología / enfoque |
| --- | --- |
| Aplicación e interfaz | Rust |
| Framework gráfico nativo | GPUI 0.2.2 (prueba de concepto en Windows) |
| Almacenamiento de texto | Ropey (planificado) |
| Resaltado de sintaxis | Tree-sitter (planificado) |
| Servicios asíncronos | Tokio (candidato) |
| Inteligencia de lenguajes | LSP (planificado) |
| Depuración | DAP (planificado) |
| Extensiones | WebAssembly / Wasmtime (candidato) |

Consultá la [documentación de arquitectura](docs/architecture.md) y los [contratos del núcleo](docs/contracts/README.md) para obtener más detalles.

## Objetivos de rendimiento

Estos son objetivos de ingeniería, **no resultados de benchmarks publicados**:

| Métrica | Objetivo inicial |
| --- | --- |
| Memoria del editor en reposo (sin servicios externos) | 60–120 MB |
| Tiempo de inicio | Menos de 1 segundo |
| Uso de CPU en reposo | Menos del 1 % en el equipo de referencia |
| Instancias de motores de navegador incorporados | 0 |

El rendimiento se evaluará mediante cargas de trabajo reproducibles, documentando el hardware, el perfil de compilación y el método de medición. Los servidores de lenguaje, las terminales y las herramientas de IA se medirán por separado cuando corresponda.

## Primeros pasos

### Requisitos previos (Windows)

- Windows 11 x64 (plataforma inicial de desarrollo y pruebas).
- [Rust estable mediante rustup](https://rustup.rs/) con la cadena de herramientas MSVC.
- Visual Studio Build Tools con Desarrollo de escritorio con C++ y un SDK de Windows.
- [Git](https://git-scm.com/).
- PowerShell 7.5 o posterior para los scripts de coordinación del repositorio.

Desde PowerShell, configurá Rust:

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
rustup default stable-x86_64-pc-windows-msvc
rustup component add rustfmt clippy
```

### Compilar desde el código fuente

Cloná este repositorio utilizando el menú **Code** de GitHub y luego abrí una terminal en la raíz del repositorio.

```powershell
cargo build --workspace --locked
cargo run --locked -p nexo-app
```

Durante la integración del prototipo nativo, el punto de entrada de la aplicación todavía puede mostrar un mensaje de versión en lugar de iniciar una interfaz gráfica completa.

### Comprobaciones de desarrollo

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked --all-targets
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
```

## Cómo se está construyendo Nexo

Nexo es un experimento de desarrollo de software multiagente dirigido por humanos. OpenAI Codex se centra en el núcleo, la arquitectura y la integración; Google Antigravity se centra en la interfaz nativa y la interacción. Ambos agentes utilizan un repositorio compartido, dependencias entre tareas, reservas cooperativas de archivos, revisiones independientes y evidencias de pruebas registradas.

El desarrollo asistido por IA no sustituye la validación técnica ni la responsabilidad humana sobre el proyecto.

Consultá [AGENTS.md](AGENTS.md) y el [protocolo de coordinación](docs/coordination.md) antes de editar el repositorio. El protocolo de coordinación prevalece sobre las instrucciones anteriores de worktrees del plan original.

## Contribuciones

Los comentarios, informes de errores y debates técnicos constructivos son bienvenidos. A medida que el proyecto madure, serán especialmente útiles las contribuciones de código Rust, accesibilidad, pruebas, documentación y compatibilidad multiplataforma.

Antes de proponer un cambio:

1. Revisá el [índice de tareas](docs/tasks/INDEX.md) y los issues existentes para evitar duplicar trabajo.
2. Abrí un issue o una discusión para coordinar cambios arquitectónicos importantes, cuando estas funciones estén habilitadas.
3. Mantené los cambios acotados, respetá las reglas de coordinación del repositorio e incluí las pruebas pertinentes.
4. Documentá el origen y la licencia de cualquier código externo adaptado.
5. Incluí evidencias reproducibles para las afirmaciones sobre rendimiento.

## Licencia

Nexo IDE aspira a ser un proyecto de código abierto. La licencia definitiva del código original del proyecto está pendiente de confirmación por parte de su responsable. Hasta que se publique una licencia aplicable a todo el proyecto, la disponibilidad pública del código fuente por sí sola no concede permisos generales para reutilizarlo o redistribuirlo.

La prueba de concepto de GPUI incluye código adaptado de `examples/input.rs` de GPUI 0.2.2, atribuido a Zed Industries, Inc. La licencia Apache 2.0 correspondiente se conserva en [crates/ui/LICENSE-APACHE](crates/ui/LICENSE-APACHE). Los componentes de terceros conservan sus respectivas licencias.

## Comunidad

Seguí el desarrollo a través de este repositorio de GitHub. Está prevista la publicación de registros de desarrollo en Instagram y TikTok; los enlaces a las cuentas oficiales se agregarán cuando estén disponibles.

Si te interesa la idea de un IDE nativo y liviano desarrollado en Rust, considerá darle una estrella al repositorio y seguir sus avances.

---

<div align="center">

**Nexo IDE — Nativo por diseño.**

Hecho con Rust, curiosidad y el compromiso de construir mejores herramientas para desarrolladores.

</div>
