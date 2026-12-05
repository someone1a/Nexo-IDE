# Spike GPUI en Windows (`A-002`)

Evaluación técnica experimental de **GPUI (`gpui = "0.2.2"`)** en **Windows 11 x64** para determinar su viabilidad como framework gráfico nativo de **Nexo IDE** antes de su fijación en `C-003`.

**Conclusión:** **VIABLE con toolchain MSVC (`x86_64-pc-windows-msvc`)**. GPUI `0.2.2` abre ventanas nativas Win32, renderiza texto editable con soporte Unicode/grafemas y aceleración GPU **Direct3D 11.1 + DirectComposition + DirectWrite** sobre **AMD Radeon(TM) Graphics**, responde a DPI (`125%`), redimensionamiento, teclado y mouse, y no introduce Electron, Chromium ni WebView. **Incompatibilidad / restricción clave:** en el entorno actual sin MSYS2/MinGW-w64, el target `x86_64-pc-windows-gnu` falla en compilación; el build oficial de Windows debe fijar **`x86_64-pc-windows-msvc`** con Visual Studio Build Tools + Windows SDK.

---

## 1. Entorno de verificación

| Componente | Valor observado |
| --- | --- |
| Sistema operativo | `Microsoft Windows 11 Pro`, versión `10.0.26200` (`64 bits`) |
| GPU | `AMD Radeon(TM) Graphics` (`AMD Radeon Graphics Processor (0x1681)`), driver `32.0.21045.29003` |
| Toolchain Rust | `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| Build Tools C++ / SDK | Visual Studio 2022 BuildTools (`Microsoft.VisualStudio.Component.VC.Tools.x86.x64`) + Windows Kits 10 SDK `10.0.26100.0` (`rc.exe`, `fxc.exe`) |
| Código del spike | [crates/ui/src/gpui_spike.rs](file:///C:/Users/carra/Desktop/Nexo-IDE/crates/ui/src/gpui_spike.rs) (validado en proyecto temporal con `gpui = "0.2.2"`, `log = "0.4"`, `unicode-segmentation = "1.12"`) |

---

## 2. Compatibilidad de toolchains (GNU vs MSVC)

| Target | Resultado | Detalle técnico observado |
| --- | --- | --- |
| `x86_64-pc-windows-gnu` | **FALLO** (`exit 101`) | `ring v0.17.14` (transitivo por `gpui_http_client`) falla al no encontrar `gcc.exe`, y `windows-sys` falla al invocar `dlltool.exe` (no hay MSYS2/MinGW-w64 en `PATH`). Además `gpui` en `release` compila recursos Win32 (`embed-resource`) y shaders HLSL (`fxc.exe`) orientados al SDK de Windows/MSVC. |
| `x86_64-pc-windows-msvc` | **PASS** (`exit 0`) | `cargo check` (`3m 25s` en frío), `cargo build` debug (`47.42 s`, binario `24.84 MB`) y `cargo build --release` (`23.31 s`, binario `10.65 MB`, compilando HLSL `vs_4_1`/`ps_4_1` con `fxc.exe`) completaron con éxito sin modificaciones al código de GPUI. |

**Recomendación para `C-003`:** Adoptar `x86_64-pc-windows-msvc` como target oficial en Windows y documentar Visual Studio C++ Build Tools + Windows 10/11 SDK (`fxc.exe`, `rc.exe`) en CI y guía de compilación.

---

## 3. Resultados funcionales, gráficos, DPI, entrada y métricas

### 3.1 Ventana nativa, GPU y ausencia de WebView/Electron

- Creación exitosa de ventana Win32 nativa (`HWND` visible `960x640` lógicos / `1200x800` físicos a `125%`, `ExitCode=0` en `debug` y `release`).
- Backend GPU confirmado en logs de GPUI:
  - `Using GPU: AMD Radeon(TM) Graphics`
  - `Created device with Direct3D 11.1 feature level.`
  - `Use Segoe UI as UI font.` (DirectWrite)
- Módulos cargados del proceso en ejecución (`Get-Process -Module`):
  - **Gráficos/GPU nativos:** `amdenc64.dll`, `amdihk64.dll`, `amdxx64.dll`, `atidxx64.dll`, `d3d11.dll`, `dcomp.dll`, `dwrite.dll`, `dxgi.dll`.
  - **Electron / Chromium / WebView / CEF / V8 / Node:** **`0` módulos cargados**.

### 3.2 Escalado DPI, texto editable, teclado, mouse y redimensionamiento

- **DPI:** `GetDpiForWindow = 120` y `window.scale_factor() = 1.25` (`125%`), `displays = 1`. Coordenadas lógicas y físicas escalan correctamente.
- **Texto editable y Unicode:** `TextInput` con `EntityInputHandler`, conversión UTF-16 ↔ UTF-8, navegación por grafemas (`unicode-segmentation`), foco y cursor renderizado con `DirectWrite`. Texto inicial `"Nexo IDE 🚀 Rust nativo"` editado mediante mensajes Win32 reales a `"AaNexo IDE 🚀 Rust nativo"`.
- **Entrada teclado y mouse:** Eventos recibidos en GPUI mediante `PostMessageW` al `HWND` principal (`keystroke count=1 a char=Some("a")`, `text_edit count=1..2`, `mouse_down x=250.4 y=218.4`).
- **Redimensionamiento:** Tanto `window.resize(960x640)` como `Win32 SetWindowPos(1300x850)` dispararon `cx.observe_window_bounds`:
  - `count=1`: `880x560` (`scale=1.25`)
  - `count=2`: `960x640` (`scale=1.25`)
  - `count=3`: `1285.6x812.8` (`scale=1.25`)

### 3.3 Consumo inicial de memoria, CPU y arranque

- **Memoria en reposo (3 s tras estabilizar ventana, release):**
  - `WorkingSet`: **`90.91 MB`** (dentro del objetivo inicial `60–120 MB` del plan maestro).
  - `PrivateMemorySize64`: **`95.58 MB`**.
  - Hilos del proceso: `34`.
- **CPU en reposo (3 s):** `1.04%` de 1 núcleo / **`0.06%` normalizado** sobre 16 hilos lógicos (objetivo `< 1%`).
- **Ciclo arranque + timer 1 s + cierre (3 repeticiones warm, release):** `3185 ms`, `3033 ms`, `3045 ms` (~`2.0 s` de inicialización + teardown fuera del timer de 1 s). Se registra como seguimiento medir tiempo exacto hasta el primer frame interactivo en sesión de escritorio interactiva y optimizar arranque si supera `< 1 s` en `C-023`.

---

## 4. Análisis de licencias y procedencia del spike

- **`gpui` `0.2.2`:** Licencia **`Apache-2.0`** (publicado en crates.io en `https://crates.io/crates/gpui/0.2.2`, repositorio `zed-industries/zed`, Copyright 2022 - 2025 Zed Industries, Inc.).
- **Licencia adjunta:** El texto íntegro `LICENSE-APACHE` distribuido con el paquete `gpui 0.2.2` se conserva en [crates/ui/LICENSE-APACHE](../crates/ui/LICENSE-APACHE). El paquete publicado no incluye archivo `NOTICE`.
- **Procedencia y modificaciones del código fuente:** [crates/ui/src/gpui_spike.rs](../crates/ui/src/gpui_spike.rs) identifica en su cabecera que `TextInput`, `EntityInputHandler` y `TextElement` (conversiones UTF-16 ↔ UTF-8, manejo de selección, texto marcado IME y navegación por grafemas) adaptan `examples/input.rs` de `gpui 0.2.2` (Apache-2.0), modificado para incorporar `SpikeView` con paleta `Nexo Obsidian`, `SpikeLogger` para diagnóstico Direct3D 11 / DXGI, `cx.observe_window_bounds`, conteo de eventos Win32, enlaces `ctrl-*` y los argumentos `--auto-verify` / `--log-file`.
- **Dependencias transitivas activas en `x86_64-pc-windows-msvc` (`479` paquetes resueltos):**
  - `210` `MIT OR Apache-2.0`, `87` `MIT`, `66` `Apache-2.0 OR MIT`, `18` `Unicode-3.0`, `18` `MIT/Apache-2.0`, `16` `Apache-2.0`, `8` `BSD-3-Clause`, más variantes permisivas `Zlib`, `ISC`, `BSD-2-Clause`, `Unlicense`, `CC0-1.0`, `0BSD`, `BSL-1.0`.
  - **`0` dependencias copyleft o MPL-2.0** (ni GPL/LGPL/AGPL ni MPL) en el grafo resuelto para `x86_64-pc-windows-msvc`. (En el árbol multiplataforma sin filtrar aparecen `cbindgen`/`dwrote`/`option-ext` bajo `MPL-2.0` solo para Linux/macOS y `self_cell` `Apache-2.0 OR GPL-2.0-only` con opción `Apache-2.0`.)
- **Nota de identidad:** No se incorpora código GPL del editor Zed; únicamente el crate `gpui` (`Apache-2.0`) y su ejemplo Apache-2.0 debidamente atribuido para validar la viabilidad del spike antes de construir los componentes propios de Nexo IDE conforme a [docs/ui-design.md](ui-design.md).

---

## 5. Limitaciones observadas y seguimientos

1. **Contexto no interactivo del agente:** En la sesión en segundo plano `GetCursorPos` devolvió `Acceso denegado (0x80070005)` (`unable to get cursor position`), sin impedir la apertura de ventana, el renderizado DX11 ni los eventos `WM_CHAR`/`WM_LBUTTONDOWN` directos al `HWND`. Probar IME interactivo y arrastrar ventana entre monitores con distinto DPI en sesión de escritorio interactiva durante `A-010`/`A-011`.
2. **Feature opcional DXGI Debug Layer:** En perfil `debug`, Windows sin la característica opcional *Graphics Tools* registra `Failed to get DXGI debug interface` (`0x887A002D`) y continúa normalmente sin capa de depuración DXGI.
3. **Integración al workspace (`C-003`):** Falta incorporar `crates/ui/Cargo.toml` al `Cargo.toml` / `Cargo.lock` compartido (ruta reservada para `C-003` o coordinación explícita), fijar `x86_64-pc-windows-msvc` en Windows y validar builds Linux/macOS en CI.
4. **Alternativa de respaldo (no requerida):** Si en fases futuras surgiera un bloqueo insalvable en otra plataforma, la arquitectura modular tras `crates/contracts` permite sustituir `crates/ui` manteniendo intacto el núcleo (p. ej. `winit` + `wgpu`/`vello` o `iced`), aunque con mayor costo de implementación de texto/layout. Con los resultados actuales, **se recomienda aprobar GPUI `0.2.2`**.
