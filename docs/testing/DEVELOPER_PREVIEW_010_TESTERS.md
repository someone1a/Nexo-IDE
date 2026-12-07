# Nexo IDE — Developer Preview 0.1.0: Guía de pruebas privadas / Private Testing Guide (Windows x64)

> **Idioma / Language:** [Español](#es) · [English](#en)
>
> **Estado del documento / Document status:** Guía preparada para el hito privado `Developer Preview 0.1.0` (`Windows x64`). Los hashes SHA-256 definitivos, la versión exacta de empaquetado y los resultados finales del gate en Windows limpio se completarán junto con el paquete candidato de la tarea de empaquetado (`C-060-S01`). Usa siempre proyectos de prueba o copias desechables.

---

<a id="es"></a>

## Versión en Español

### 1. Qué es esta Developer Preview

**Nexo IDE Developer Preview 0.1.0** es una distribución privada preliminar para **Windows x64** del editor nativo en Rust (sin Electron, Chromium ni WebView). Su objetivo es validar en equipos Windows reales la instalación, el arranque gráfico sin consola, la gestión básica de archivos, la edición y el comportamiento general de memoria y CPU antes de continuar con las siguientes fases del proyecto.

> **Aviso importante:** Es una versión preliminar de pruebas. No la uses como herramienta principal sobre proyectos críticos o sin copia de seguridad.

---

### 2. Instalación en Windows limpio

No necesitas tener instalado Rust, Cargo, Visual Studio, Node.js, Python ni Git.

#### Opción A — Instalador por usuario (recomendado para probar instalación y desinstalación)

1. Descarga el instalador privado de `Nexo IDE Developer Preview 0.1.0 (Windows x64)` desde el canal privado indicado para testers.
2. Si aparece una advertencia de **Windows SmartScreen** por tratarse de un ejecutable privado sin firma comercial pública, revisa que el hash SHA-256 coincida con el publicado por el mantenedor antes de continuar con **Más información -> Ejecutar de todas formas**.
3. Ejecuta el instalador. La instalación es **por usuario** bajo `%LOCALAPPDATA%` (no requiere privilegios de administrador para esa ruta).
4. Comprueba que durante el proceso de instalación **no aparezcan ventanas de consola** (`CMD` o `PowerShell`), incluso si seleccionas opciones auxiliares (como acceso directo en el Escritorio o integración opcional en el `PATH` de usuario).
5. **Resultado esperado:** El instalador finaliza correctamente, crea la entrada en el Menú Inicio (y el acceso directo opcional) mostrando el icono oficial de Nexo IDE.

#### Opción B — Paquete ZIP portable

1. Descarga el archivo ZIP portable de `Nexo IDE Developer Preview 0.1.0 (Windows x64)`.
2. Verifica su SHA-256 (ver sección 3).
3. Extrae el ZIP completo en una carpeta temporal o de usuario (por ejemplo `C:\Users\<tu-usuario>\NexoPreview\`), evitando carpetas protegidas del sistema.
4. **Resultado esperado:** El contenido se extrae sin errores y el ejecutable principal queda listo para abrirse directamente con doble clic.

#### Desinstalación (Opción A) y limpieza (Opción B)

1. En **Configuración de Windows -> Aplicaciones instaladas** (o desde el desinstalador en el Menú Inicio), desinstala `Nexo IDE Developer Preview`.
2. **Resultado esperado:**
   - El desinstalador no abre ventanas de consola visibles.
   - Retira binarios instalados, accesos directos y entradas del instalador sin dejar elementos huérfanos.
   - **Conserva** tus carpetas de proyectos/workspaces y tus datos locales salvo que selecciones explícitamente eliminarlos si el desinstalador ofrece esa opción.
   - En la versión portable, basta con cerrar la aplicación y borrar la carpeta extraída.

---

### 3. Verificación de dependencias e integridad

#### 3.1 Comprobar el hash SHA-256 del paquete (opcional pero recomendado)

Antes de ejecutar el instalador o el ZIP, abre PowerShell en la carpeta de descarga y ejecuta:

```powershell
Get-FileHash .\<nombre-del-paquete> -Algorithm SHA256
```

Compara el valor obtenido con el SHA-256 oficial entregado junto al paquete candidato de Developer Preview.

#### 3.2 Verificación de dependencias en Windows limpio

1. Al ejecutar Nexo IDE por primera vez en un Windows x64 sin herramientas de desarrollo:
   - **Resultado esperado:** La ventana gráfica se abre normalmente sin mensajes de error del sistema operativo por bibliotecas faltantes (por ejemplo `VCRUNTIME140.dll`, `icuuc.dll` u otras DLLs de runtime).
2. Si Windows muestra un diálogo de error del cargador indicando que falta una DLL (por ejemplo `VCRUNTIME140.dll`), **anota el nombre exacto de la DLL** y repórtalo como fallo bloqueante de empaquetado.

---

### 4. Primer arranque

1. Abre Nexo IDE haciendo **doble clic** en el acceso directo instalado o en `nexo-app.exe` dentro de la carpeta del ZIP portable.
2. **Resultados esperados:**
   - **Sin consola:** Se abre directamente la ventana gráfica nativa de Nexo IDE. No debe aparecer ni mantenerse abierta ninguna ventana negra de `CMD` o `PowerShell`.
   - **Identidad visual:** La ventana y la barra de tareas muestran el icono oficial de Nexo IDE y el estado inicial limpio para abrir una carpeta de trabajo.
   - **Cambio de tema visual:** Prueba alternar entre los tres temas oficiales (`Nexo Obsidian`, `Nexo Daylight` y `Nexo High Contrast`) con `Ctrl+Shift+T` o desde la paleta de comandos (`Ctrl+Shift+P` o `F1`).
3. **Opciones de línea de comandos (solo si necesitas capturar un log voluntario):**
   - Si ejecutas desde una terminal existente para diagnóstico, el binario acepta `--workspace <carpeta>`, `--state-dir <carpeta>` y `--log-file <archivo>`. Para uso normal de escritorio debe abrirse por doble clic o acceso directo.

---

### 5. Apertura de proyectos web

Para probar un proyecto web realista sin arriesgar código real, **usa una copia o una carpeta de prueba desechable** que contenga archivos habituales como `index.html`, `styles.css`, `app.js`, `main.ts` y `package.json`.

1. Pulsa `Ctrl+O` (o el botón **Abrir carpeta…**) y selecciona la carpeta del proyecto web de prueba.
2. Verifica que el **Explorador** lateral muestre la estructura de carpetas y archivos del proyecto.
3. Abre varios archivos haciendo clic en el árbol o usando **Quick Open** (`Ctrl+P`).
4. **Resultados esperados:**
   - La carpeta carga sin congelar la interfaz.
   - Los archivos se abren en pestañas y muestran contenido UTF-8 legible.
   - **Nota sobre resaltado de sintaxis:** El soporte de resaltado Tree-sitter (`HTML`, `CSS`, `JavaScript`, `TypeScript`, `JSON`, `Python` y `Rust`) forma parte de los requisitos de entrada del candidato final de *Developer Preview 0.1.0*. Si estás probando una build previa en la que el resaltado aún no esté habilitado, los archivos se mostrarán en texto plano con el tema activo (ver sección 9).

---

### 6. Pruebas funcionales del editor

Realiza este recorrido sobre tu **proyecto de prueba desechable** y anota si algún paso falla:

| # | Acción de prueba | Cómo realizarla | Resultado esperado |
| --- | --- | --- | --- |
| 1 | **Crear archivo y carpeta** | Usa los botones del encabezado del Explorador o el menú contextual (clic derecho) para crear una subcarpeta (p. ej. `src`) y un archivo nuevo (p. ej. `src/demo.js`). | La carpeta y el archivo aparecen en el árbol y el archivo nuevo se abre en una pestaña del editor. |
| 2 | **Editar, deshacer/rehacer y Unicode** | Escribe texto con acentos, símbolos o emojis (p. ej. `// Prueba áéíóú — Nexo`), inserta varias líneas, deshaz y rehace cambios. | El cursor y el texto responden sin saltos ni caracteres corruptos; el indicador de modificación (*dirty*) aparece en la pestaña. |
| 3 | **Guardar y reabrir** | Pulsa `Ctrl+S`, cierra la aplicación (`Ctrl+Q` o botón cerrar ventana) y vuelve a abrir Nexo IDE sobre la misma carpeta. | El indicador *dirty* desaparece al guardar; al reabrir se conservan los bytes guardados en disco y el tema seleccionado. |
| 4 | **Renombrar con pestaña abierta** | Con `src/demo.js` abierto (sin cambios pendientes), renómbralo desde el Explorador (prueba también cambiar solo mayúsculas/minúsculas, p. ej. `demo.js` → `Demo.js`). | El árbol y la pestaña abierta actualizan el nombre correctamente y conservan el contenido del documento. |
| 5 | **Protección ante cambios sin guardar** | Edita un archivo sin guardar e intenta cerrar la pestaña (`Ctrl+W`) o la ventana (`Ctrl+Q`). | Nexo IDE exige confirmación explícita antes de descartar cambios; no cierra ni sobrescribe en silencio. |
| 6 | **Eliminación recuperable** | Sobre un archivo o carpeta de prueba (sin cambios pendientes), ejecuta **Eliminar** desde el menú contextual y confirma el diálogo explícito. | El elemento desaparece del árbol tras confirmar; el alcance y la ruta son visibles en el diálogo. Si cancelas, nada se elimina. *(Ver nota de recuperación local en sección 9).* |
| 7 | **Quick Open y Paleta de comandos** | Pulsa `Ctrl+P`, escribe parte de un nombre de archivo y pulsa `Enter`. Luego pulsa `Ctrl+Shift+P` (o `F1`) y ejecuta un comando (p. ej. cambiar tema). | Quick Open filtra archivos del workspace y abre el elegido; la paleta ejecuta el comando y `Esc` cierra ambos overlays. |
| 8 | **Muestra de resaltado (si aplica en la build)** | Abre archivos `.html`, `.css`, `.js`, `.ts`, `.json`, `.py` o `.rs` y comprueba el scroll vertical y los temas claro/oscuro. | Si el candidato ya incluye resaltado de sintaxis, los tokens se colorean según el tema activo sin bloquear el scroll ni la escritura. |
| 9 | **Conflicto externo (opcional)** | Abre un archivo, edítalo sin guardar en Nexo, modifícalo desde el Bloc de notas en disco y luego intenta guardar en Nexo (`Ctrl+S`). | Nexo detecta el cambio externo y **no sobrescribe en silencio** la versión del disco. |

---

### 7. Medición básica de RAM y CPU

Estas mediciones ayudan a detectar consumos anómalos en equipos reales de testers.

#### Opción rápida — Administrador de tareas de Windows

1. Abre Nexo IDE con una carpeta de prueba y 2 o 3 archivos abiertos.
2. Deja el editor abierto **sin escribir ni mover el ratón durante ~10 segundos** (estado de reposo).
3. Abre el **Administrador de tareas** (`Ctrl+Shift+Esc`), ve a **Detalles** (o **Procesos**) y busca `nexo-app.exe`.
4. Anota:
   - **Memoria (conjunto de trabajo privado / RAM)** en reposo.
   - **CPU (%)** en reposo.
5. Luego haz scroll rápido o abre un archivo grande de prueba y observa si la CPU vuelve a ~0–1% al detenerte y si la memoria se estabiliza.

#### Opción precisa — PowerShell (sin instalar herramientas)

Con `nexo-app.exe` abierto en reposo (~10 s sin interacción), ejecuta en PowerShell:

```powershell
Get-Process nexo-app | Select-Object Name, Id,
  @{Name='WorkingSet_MB';Expression={[math]::Round($_.WorkingSet64 / 1MB, 2)}},
  @{Name='PrivateMem_MB';Expression={[math]::Round($_.PrivateMemorySize64 / 1MB, 2)}},
  @{Name='CPU_Seconds';Expression={[math]::Round($_.CPU, 2)}}
```

Para estimar el porcentaje medio de CPU en reposo durante 10 segundos:

```powershell
$p1 = Get-Process nexo-app
$t1 = $p1.TotalProcessorTime
Start-Sleep -Seconds 10
$p2 = Get-Process nexo-app
$t2 = $p2.TotalProcessorTime
$cores = [Environment]::ProcessorCount
[math]::Round((($t2 - $t1).TotalSeconds / (10 * $cores)) * 100, 3)
```

---

### 8. Privacidad, telemetría y reporte voluntario de errores

#### 8.1 Privacidad y ausencia de telemetría obligatoria

- Nexo IDE Developer Preview **no recopila ni envía telemetría automática**.
- No envía archivos, rutas, métricas de uso ni informes de fallos en segundo plano.
- Todo reporte de errores y cualquier registro (`--log-file`) o captura adjunta es **100% voluntario** y debe enviarse manualmente por el canal privado indicado a los testers.

#### 8.2 Limpieza de datos privados antes de compartir diagnósticos

Antes de enviar un log, captura de pantalla o reporte, revisa y sustituye manualmente:

1. **Rutas personales:** Reemplaza `C:\Users\<tu-nombre>\...` por `C:\Users\<USER>\...`.
2. **Nombres o fragmentos de proyectos privados:** No adjuntes código propietario; reproduce el problema con un proyecto de prueba desechable siempre que sea posible.
3. **Credenciales y secretos:** Verifica que capturas y logs no muestren tokens, contraseñas, variables de entorno sensibles, claves SSH/API ni URLs internas privadas.

#### 8.3 Plantilla de reporte voluntario (copiar y completar)

```markdown
### Reporte de pruebas — Nexo IDE Developer Preview 0.1.0

- **Versión / Build / SHA-256:** (ej. 0.1.0-dp / portable o instalador / SHA-256)
- **Entorno:** Windows 11/10 x64 (versión/compilación), RAM total, GPU/pantalla y escala DPI (ej. 100%, 125%, 150%)
- **Tipo de instalación:** [ ] Instalador por usuario   [ ] ZIP portable
- **Área afectada:** (ej. Instalación, Arranque, Explorador, Editor, Quick Open, Temas, Desinstalación)
- **Impacto / Severidad:** [ ] Bloqueante (cierre/pérdida)  [ ] Alto  [ ] Medio  [ ] Bajo / Visual

#### Pasos para reproducir
1. ...
2. ...
3. ...

#### Resultado esperado
...

#### Resultado observado
...

#### Medición básica (opcional)
- RAM en reposo: ___ MB (`WorkingSet` / `Private`)
- CPU en reposo: ___ %
- ¿Apareció alguna ventana de consola? [ ] No  [ ] Sí (describir cuándo)

#### Diagnósticos adjuntos (sanitizados)
- [ ] Confirmado que retiré rutas personales (`C:\Users\<USER>`), credenciales y código privado.
```

---

### 9. Limitaciones conocidas de Developer Preview

Ten en cuenta las siguientes limitaciones actuales de esta etapa preliminar (para evitar esperar funciones que aún no están implementadas):

1. **Funcionalidades aún no implementadas (fases posteriores del roadmap):**
   - Sin terminal integrada (PTY), panel Git integrado, LSP (autocompletado, ir a definición, diagnósticos), búsqueda/reemplazo global en todo el workspace, splits avanzados de editor, asistencia de IA integrada, depurador (DAP), extensiones WASM ni soporte oficial para Linux/macOS en esta preview.
2. **Resaltado de sintaxis y empaquetado:**
   - El resaltado de sintaxis Tree-sitter (`C-020` / `A-020`) y el empaquetado definitivo con instalador/ZIP (`C-060-S01`) forman parte del cierre de *Developer Preview 0.1.0*. En builds previas sin esas fichas integradas, el editor muestra texto plano sin coloreado sintáctico.
3. **Eliminación y recuperación local:**
   - En la implementación base actual del explorador (`A-022-S01`), la eliminación/respaldo conserva copias de recuperación locales (`.nexo-save-*`) mientras se evalúa e integra la eliminación recuperable fuera del workspace definida para el hito.
4. **Rutas ambiguas por mayúsculas/minúsculas en Windows:**
   - Para proteger la integridad de los búferes abiertos, el shell rechaza de forma conservadora abrir o mutar de forma simultánea rutas que colisionen solo por mayúsculas/minúsculas con pestañas ya abiertas o pendientes (salvo el renombrado directo de solo mayúsculas sobre el elemento exacto).
5. **Validación de rendimiento:**
   - Los objetivos de rendimiento del proyecto (como arranque frío `< 1 s` y latencia `p95 < 16.7 ms`) siguen en curso de instrumentación y optimización en fases posteriores.
6. **Firma de Windows SmartScreen:**
   - Al ser una distribución privada temprana sin certificado comercial extendido, Windows Defender SmartScreen puede mostrar una advertencia en la primera ejecución.

---

<a id="en"></a>

## English Version

### 1. What This Developer Preview Is

**Nexo IDE Developer Preview 0.1.0** is an early private **Windows x64** preview of the native Rust editor (no Electron, Chromium, or WebView). Its purpose is to validate clean-Windows installation, console-free GUI launch, basic file management, editing, and baseline RAM/CPU behavior on real Windows machines before advancing to later phases.

> **Important notice:** This is an early preview build. Always test using disposable or copied sample projects rather than critical work.

---

### 2. Clean Windows Installation

You do **not** need Rust, Cargo, Visual Studio, Node.js, Python, or Git installed.

#### Option A — Per-user installer (recommended to test install and uninstall)

1. Download the private `Nexo IDE Developer Preview 0.1.0 (Windows x64)` installer from the private tester channel.
2. If **Windows SmartScreen** shows a warning because this is an unsigned/private preview build, verify the SHA-256 checksum provided by the maintainer before selecting **More info -> Run anyway**.
3. Run the installer. Installation targets your user profile under `%LOCALAPPDATA%` (no administrator elevation required for user-scope install).
4. Watch closely during installation: **no console windows (`CMD` or `PowerShell`) should appear**, even when toggling optional tasks such as Desktop shortcut or optional user `PATH` integration.
5. **Expected result:** Installation finishes cleanly and creates the Start Menu entry (and optional shortcut) displaying the official Nexo IDE icon.

#### Option B — Portable ZIP package

1. Download the `Nexo IDE Developer Preview 0.1.0 (Windows x64)` portable ZIP.
2. Verify its SHA-256 hash (see Section 3).
3. Extract the entire ZIP into a normal user folder (for example `C:\Users\<your-user>\NexoPreview\`), avoiding protected system directories.
4. **Expected result:** Extraction completes cleanly and the main executable launches directly on double-click.

#### Uninstallation (Option A) and cleanup (Option B)

1. Open **Windows Settings -> Installed apps** (or run the Start Menu uninstaller) and uninstall `Nexo IDE Developer Preview`.
2. **Expected result:**
   - The uninstaller runs without visible console windows.
   - It removes installed binaries, shortcuts, and installer entries without leaving orphan entries.
   - It **preserves** your workspaces and user data unless you explicitly choose to remove them if prompted.
   - For the portable ZIP, close the app and delete the extracted folder.

---

### 3. Dependency and Integrity Verification

#### 3.1 Verify the package SHA-256 checksum (optional but recommended)

In PowerShell inside your Downloads folder, run:

```powershell
Get-FileHash .\<package-filename> -Algorithm SHA256
```

Compare the output with the official SHA-256 published with the Developer Preview candidate.

#### 3.2 Clean-Windows dependency check

1. Launch Nexo IDE for the first time on a clean Windows x64 system without developer tools:
   - **Expected result:** The GUI window opens normally with zero OS loader errors about missing DLLs (such as `VCRUNTIME140.dll`, `icuuc.dll`, or runtime libraries).
2. If Windows displays a loader error naming a missing DLL (for example `VCRUNTIME140.dll`), **record the exact DLL name** and report it as a blocking packaging issue.

---

### 4. First Launch

1. Launch Nexo IDE by **double-clicking** the installed shortcut or `nexo-app.exe` inside the extracted portable folder.
2. **Expected results:**
   - **No console window:** The native GUI window opens directly. No black `CMD` or `PowerShell` window should flash or stay open.
   - **Visual identity:** The window and taskbar show the official Nexo IDE icon and a clean initial state prompting you to open a workspace folder.
   - **Theme switching:** Try switching across the three built-in themes (`Nexo Obsidian`, `Nexo Daylight`, and `Nexo High Contrast`) with `Ctrl+Shift+T` or via the Command Palette (`Ctrl+Shift+P` or `F1`).
3. **Optional CLI flags (only when capturing a voluntary diagnostic log):**
   - When invoked from an existing terminal for diagnostics, the executable accepts `--workspace <folder>`, `--state-dir <folder>`, and `--log-file <file>`. Normal desktop usage should be tested by double-click or shortcut.

---

### 5. Opening Web Projects

To test a realistic web project without risking live code, **use a disposable sample folder or copy** containing common web files such as `index.html`, `styles.css`, `app.js`, `main.ts`, and `package.json`.

1. Press `Ctrl+O` (or click **Open Folder…**) and choose the test web project folder.
2. Confirm the **Explorer** sidebar displays the project tree.
3. Open several files by clicking in the tree or pressing **Quick Open** (`Ctrl+P`).
4. **Expected results:**
   - The folder loads without freezing the UI.
   - Files open in tabs with readable UTF-8 content.
   - **Syntax highlighting note:** Tree-sitter syntax highlighting (`HTML`, `CSS`, `JavaScript`, `TypeScript`, `JSON`, `Python`, and `Rust`) is an entry requirement for the final *Developer Preview 0.1.0* candidate. If you are testing an earlier build where highlighting is not integrated yet, files appear in plain text styled with the active theme (see Section 9).

---

### 6. Functional Editor Tests

Run through this checklist on your **disposable test project** and note any failures:

| # | Test action | How to test | Expected result |
| --- | --- | --- | --- |
| 1 | **Create file and folder** | Use the Explorer header buttons or right-click context menu to create a subfolder (e.g., `src`) and a new file (e.g., `src/demo.js`). | The folder and file appear in the tree and the newly created file opens in an editor tab. |
| 2 | **Edit, undo/redo, and Unicode** | Type text including accents, symbols, or emojis (e.g., `// Test áéíóú — Nexo`), add multiple lines, undo and redo edits. | Cursor and text update smoothly without garbled characters; the tab shows its unsaved (*dirty*) indicator. |
| 3 | **Save and reopen** | Press `Ctrl+S`, close Nexo IDE (`Ctrl+Q` or window close button), and reopen the same workspace folder. | The *dirty* indicator clears on save; reopening restores the saved file contents and selected theme. |
| 4 | **Rename with open tab** | With `src/demo.js` open (clean), rename it from the Explorer (also test case-only rename such as `demo.js` → `Demo.js`). | The tree and open tab update to the new name while keeping document content intact. |
| 5 | **Unsaved-changes protection** | Edit a file without saving and try closing the tab (`Ctrl+W`) or the window (`Ctrl+Q`). | Nexo IDE asks for explicit confirmation before discarding edits; it never silently closes or discards changes. |
| 6 | **Recoverable deletion** | Right-click a disposable test file or folder (clean) and choose **Delete**, then confirm the dialog. | The entry disappears after explicit confirmation; target path and scope are shown clearly. Canceling leaves disk untouched. *(See local recovery note in Section 9).* |
| 7 | **Quick Open & Command Palette** | Press `Ctrl+P`, type part of a filename, and press `Enter`. Next press `Ctrl+Shift+P` (or `F1`) and run a command (e.g., switch theme). | Quick Open filters workspace files and opens the selection; Command Palette runs the command and `Esc` dismisses overlays. |
| 8 | **Syntax highlighting sample (if enabled in build)** | Open `.html`, `.css`, `.js`, `.ts`, `.json`, `.py`, or `.rs` files, scroll vertically, and switch light/dark themes. | When syntax highlighting is included in the candidate build, tokens follow the active theme without blocking scrolling or typing. |
| 9 | **External conflict detection (optional)** | Open a file, make an unsaved edit in Nexo, modify the same file on disk with Notepad, then try `Ctrl+S` in Nexo. | Nexo detects the external change and **does not silently overwrite** the file on disk. |

---

### 7. Basic RAM and CPU Measurement

These measurements help identify abnormal resource usage on real tester hardware.

#### Quick option — Windows Task Manager

1. Open Nexo IDE with a test folder and 2–3 open files.
2. Leave the editor **idle for ~10 seconds** (do not type or move the mouse inside it).
3. Open **Task Manager** (`Ctrl+Shift+Esc`), go to **Details** (or **Processes**), and find `nexo-app.exe`.
4. Record:
   - **Memory (Private Working Set / RAM)** while idle.
   - **CPU (%)** while idle.
5. Scroll rapidly or open a large sample file and check that CPU drops back near ~0–1% once idle again and memory stabilizes.

#### Accurate option — PowerShell (no extra tools required)

With `nexo-app.exe` idle (~10 s without interaction), run in PowerShell:

```powershell
Get-Process nexo-app | Select-Object Name, Id,
  @{Name='WorkingSet_MB';Expression={[math]::Round($_.WorkingSet64 / 1MB, 2)}},
  @{Name='PrivateMem_MB';Expression={[math]::Round($_.PrivateMemorySize64 / 1MB, 2)}},
  @{Name='CPU_Seconds';Expression={[math]::Round($_.CPU, 2)}}
```

To estimate average idle CPU % over 10 seconds:

```powershell
$p1 = Get-Process nexo-app
$t1 = $p1.TotalProcessorTime
Start-Sleep -Seconds 10
$p2 = Get-Process nexo-app
$t2 = $p2.TotalProcessorTime
$cores = [Environment]::ProcessorCount
[math]::Round((($t2 - $t1).TotalSeconds / (10 * $cores)) * 100, 3)
```

---

### 8. Privacy, Telemetry, and Voluntary Bug Reporting

#### 8.1 Privacy and no mandatory telemetry

- Nexo IDE Developer Preview **does not collect or send automatic telemetry**.
- It does not upload files, paths, usage metrics, or crash reports in the background.
- Every bug report and any attached log (`--log-file`) or screenshot is **100% voluntary** and manually submitted by you through the private tester channel.

#### 8.2 Removing private data before sharing diagnostics

Before sharing any log, screenshot, or report, manually review and scrub:

1. **Personal paths:** Replace `C:\Users\<your-name>\...` with `C:\Users\<USER>\...`.
2. **Private project data:** Avoid sharing proprietary code; reproduce bugs with a disposable sample project whenever possible.
3. **Credentials and secrets:** Check logs and screenshots to ensure no tokens, passwords, sensitive environment variables, SSH/API keys, or private internal URLs are visible.

#### 8.3 Voluntary bug report template (copy and fill in)

```markdown
### Bug Report — Nexo IDE Developer Preview 0.1.0

- **Version / Build / SHA-256:** (e.g., 0.1.0-dp / installer or portable / SHA-256)
- **Environment:** Windows 11/10 x64 (build), total RAM, GPU/display, DPI scaling (e.g., 100%, 125%, 150%)
- **Package type:** [ ] Per-user installer   [ ] Portable ZIP
- **Affected area:** (e.g., Install, Launch, Explorer, Editor, Quick Open, Themes, Uninstall)
- **Impact / Severity:** [ ] Blocker (crash/data loss)  [ ] High  [ ] Medium  [ ] Low / Visual

#### Steps to reproduce
1. ...
2. ...
3. ...

#### Expected result
...

#### Actual result
...

#### Basic measurements (optional)
- Idle RAM: ___ MB (`WorkingSet` / `Private`)
- Idle CPU: ___ %
- Did any console window appear? [ ] No  [ ] Yes (describe when)

#### Attached diagnostics (sanitized)
- [ ] Confirmed I removed personal paths (`C:\Users\<USER>`), credentials, and private code.
```

---

### 9. Known Limitations of Developer Preview

Keep the following current limitations in mind so expectations stay aligned with what is implemented today:

1. **Features not yet implemented (later roadmap phases):**
   - No integrated terminal (PTY), Git sidebar panel, LSP (autocomplete, go-to-definition, diagnostics), global workspace search/replace, advanced editor splits, integrated AI panel, debugger (DAP), WASM extensions, or official Linux/macOS support in this preview.
2. **Syntax highlighting and packaging status:**
   - Tree-sitter syntax highlighting (`C-020` / `A-020`) and final installer/ZIP packaging (`C-060-S01`) are part of the *Developer Preview 0.1.0* assembly gate. In earlier builds without those tasks integrated, files render as plain text using the active theme.
3. **Deletion and local recovery:**
   - In the current Explorer baseline (`A-022-S01`), deletions/backups store local recovery copies (`.nexo-save-*`) while out-of-workspace recoverable deletion is evaluated and integrated for the milestone.
4. **Case-ambiguous paths on Windows:**
   - To protect open editor buffers, the shell conservatively blocks opening or mutating paths that conflict only by casing with already open or pending tabs (except direct case-only renaming of an exact target).
5. **Performance targets:**
   - Long-term engineering targets (such as `< 1 s` cold startup and `p95 < 16.7 ms` input-to-frame latency) are still pending instrumentation and optimization in later phases.
6. **Windows SmartScreen prompt:**
   - Because this is an early private distribution without a commercial EV code-signing certificate, Windows Defender SmartScreen may display a warning on first run.
