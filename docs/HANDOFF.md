# Traspaso de Nexo IDE

Estado verificado el 5 de diciembre de 2026. Repositorio compartido en C:/Users/carra/Desktop/Nexo-IDE, rama main. La fase 00 está cerrada y hay un release de escritorio funcional con archivos reales. El MVP espera los cierres A-013 y C-013-S01 y el gate C-014. El HEAD de producto antes del traspaso era a16c121. La autorización documental se registró en 3156a93. Consultar HEAD y las reservas al reanudar.

## Arquitectura y decisiones

- Rust nativo, GPUI 0.2.2 y Windows x64 MSVC como escritorio validado. El núcleo compila con las características predeterminadas sin GPUI. La aplicación gráfica de Windows usa la característica optativa desktop. Linux y macOS tienen CI de núcleo configurada. Electron, Chromium y WebView están excluidos.
- Codex posee crates/app, núcleo, contratos, manifiestos compartidos e integración. Antigravity posee crates/ui, assets y themes. El grafo fluye de app a UI y a los servicios. UI no depende de app. Véanse [arquitectura](architecture.md), [ADR 0002](adr/0002-gpui-windows.md) y [contrato de ensamblaje](tasks/APP_ASSEMBLY.md).
- nexo-editor-core usa Ropey, rangos UTF-8, revisiones y transacciones agrupadas. DesktopWorkspace posee WorkspaceFiles, asigna un WorkspaceId único por instancia e inyecta el backend real en ShellLaunchConfig::production. El backend en memoria sigue disponible en el shell de demostración.
- WorkspaceFiles confina rutas, compara la versión observada y publica sin reemplazar nombres ocupados por otro proceso. Conserva la versión anterior y comunica la recuperación. El destino puede estar ausente brevemente y el sistema de archivos debe admitir enlaces duros. La UI mantiene el búfer ante errores y revalida identidad, generación, revisión y secuencia. El guardado y la persistencia se ejecutan fuera del hilo gráfico. El estado se guarda por raíz canónica bajo LOCALAPPDATA/Nexo IDE/sessions por defecto.
- [Nexo Extension Bridge](tasks/NEXO_EXTENSION_BRIDGE.md) y las mejoras del sistema de coordinación quedan para después del MVP. La licencia general y la publicación del proyecto siguen pendientes de decisión.

## Git, tareas y reservas

| Referencia | Estado observado |
| --- | --- |
| 5f4cb6d | Cierre de A-012 y autorización de C-013-S01. |
| 111e474 | C-013 DONE tras la revisión independiente de Antigravity. |
| 8174000 | A-013 integrada y revisada por Codex. Su ficha e índice siguen REVIEW. La reserva de Antigravity figura committed y vencida en la última consulta. |
| 1fb2191 y a16c121 | Lanzador de producción y registro de C-013-S01 en REVIEW. Su reserva se liberó. Falta aprobación independiente de Antigravity sobre el código actual. |
| C-014 | TODO, depende de A-013. Gate contractual del MVP y revisión independiente al entregar. |

No había cambios staged, unstaged ni archivos no ignorados sin seguimiento antes del traspaso. La única reserva ajena observada era A-013. Consultar [el índice](tasks/INDEX.md), [la revisión de A-013](evidence/A-013-review.md) y [la evidencia de producción](evidence/C-013-S01.md). El último cambio ajeno de presentación observado fue 3c4a5e7, sobre README y logo.

## Release y validación

Ejecutable comprobado: C:/Users/carra/Desktop/Nexo-IDE/target/release/nexo-app.exe, 13.318.144 bytes. Reutilizar el target y la caché MSVC disponibles. Ejecutar en una consola de desarrollador VS x64 con Rust estable, Clippy, rustfmt y Windows SDK.

```powershell
cargo +stable-x86_64-pc-windows-msvc build --locked --offline -p nexo-app --bin nexo-app --features desktop --release
cargo fmt --all -- --check
cargo +stable-x86_64-pc-windows-msvc metadata --locked --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc
cargo +stable-x86_64-pc-windows-msvc clippy --workspace --features nexo-app/desktop --locked --offline --all-targets -- -D warnings
cargo +stable-x86_64-pc-windows-msvc test --workspace --features nexo-app/desktop --locked --offline
```

Arranque vacío por defecto. Para una prueba aislada usar --workspace, --state-dir y --log-file. El release se verificó con archivos desechables: Quick Open, paleta, edición y guardado real, copia de recuperación, conflicto externo sin sobrescritura, cambio de carpeta, restauración de pestaña y tema, y cierre nativo que protege documentos modificados. Pasaron las cinco pruebas de nexo-app con desktop y Clippy acotado. Antigravity informó 63 pruebas integradas y Clippy para A-013 antes del lanzador final. La suite integrada sobre el HEAD de producto queda para el gate C-014.

Medidas del release de crates/app: mediana de 533 ms en cinco arranques hasta ventana y registro de apertura, Working Set de 52,98 MiB, Private Bytes de 73,67 MiB y CPU normalizada de 0,0647 % durante una muestra de tres segundos. Las cifras son del entorno de prueba Windows MSVC con Direct3D 11.1. Quedan pendientes arranque en frío controlado, medición del primer frame interactivo y mediciones largas de reposo. Las anteriores líneas de base de UI se conservan en sus evidencias y corresponden a builds de demostración.

Siguen pendientes CI hospedada, prueba Unix de symlinks, auditoría RustSec actualizada, incompatibilidad futura de proc-macro-error2 y arrastre interactivo de divisores. Consultar [C-012](evidence/C-012.md) y [C-003](evidence/C-003.md) para los límites y seguimientos.

## Continuación prioritaria

1. Leer AGENTS.md, [plan maestro](../PLAN_NEXO_IDE.md), [coordinación](coordination.md), índice y contratos. Verificar git status, HEAD y coordination.ps1 List antes de escribir.
2. Confirmar con Antigravity el cese de la sesión anterior de A-013 si la reserva sigue vencida. Inspeccionar las rutas y usar la vía oficial de recuperación descrita en coordinación. Con las rutas limpias y la aprobación ya registrada, verificar la liberación antes de cerrar A-013 por ADMIN. No forzar ni editar el registro local.
3. Recibir y verificar la aprobación independiente de C-013-S01 sobre 1fb2191 y el estado actual. Registrar revisor, commits y alcance antes de cerrar por ADMIN.
4. Reservar C-014 cuando quede READY. Ejecutar el gate completo y la comprobación gráfica reproducible con archivos temporales. Registrar build, artefacto, métricas y resultados y someter a revisión independiente antes de declarar cerrado el MVP.
5. Continuar las tareas READY propias según el índice. Coordinar con Antigravity cada cambio de contrato y Grant de rutas compartidas antes de reservar. Usar Reserve, Extend, Renew, Submit, Commit y Release conforme al protocolo. Solo Codex integra y actualiza el índice. Sin staging manual, cambio de rama ni push sin autorización.

## Incidente de coordinación

TRAE continúa excluido de escrituras e integración. Preservar el [informe del incidente 001](evidence/COORDINATION_INCIDENT_001.md), la referencia refs/recovery/coordination-incident-001 y el respaldo local .nexo/incident-001-5a991048. La atribución por línea de las correcciones antiguas sigue limitada. El código de A-012 se preservó en 532b403 y la regularización documental aprobada está en 205746b. Nunca reconstruir tokens, snapshots ni aprobaciones ni reescribir el historial para corregir estados.
