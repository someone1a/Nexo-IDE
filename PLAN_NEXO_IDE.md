Nexo IDE — Plan maestro multiagente
Nombre provisional. Estado inicial: planificación; ninguna funcionalidad se considera implementada.
Objetivo: editor de código nativo, inspirado en VS Code, escrito en Rust, sin Electron ni WebView. Windows primero; Linux y macOS como objetivos de portabilidad.

1. Instrucciones para ambos agentes
Leer este archivo antes de modificar el repositorio. El plan es la fuente de verdad para alcance, dependencias y propiedad. Codex y Antigravity deben ejecutar tareas reales, no limitarse a generar propuestas. No declarar una tarea terminada sin evidencia verificable. No modificar archivos que pertenezcan al otro agente sin una tarea de transferencia explícita.
- Codex (C): arquitectura, núcleo, protocolos, seguridad, integración, pruebas y empaquetado.
- Antigravity (A): interfaz nativa, interacción, accesibilidad, componentes visuales y pruebas de UX.
- El usuario decide cambios de alcance, licencias, publicación, compras y operaciones externas sensibles.
- No usar datos privados, credenciales reales ni servicios de pago en pruebas. No subir código ni publicar releases sin autorización.
- No asumir que ambos agentes comparten sesiones, memoria o procesos. La coordinación ocurre mediante Git y archivos de tareas.
2. Arquitectura y decisiones iniciales
Cargo workspace, Rust estable, UI nativa. GPUI es el candidato inicial, sujeto a una prueba de compilación y licencia en Windows; evaluar alternativas nativas si falla. No construir el motor gráfico desde cero. Ropey para texto, Tree-sitter para sintaxis, Tokio para procesos asíncronos, LSP sobre JSON-RPC, portable-pty y un emulador de terminal compatible, Git mediante una biblioteca Rust o un adaptador al ejecutable, DAP para depuración y Wasmtime como candidato para extensiones. Verificar versiones, licencias, plataformas y mantenimiento antes de fijar dependencias. Los servidores de lenguaje y herramientas externas pueden estar escritos en otros lenguajes; el código propio de la aplicación y su UI serán Rust.
Cargo.toml
AGENTS.md
PLAN_NEXO_IDE.md
docs/
  architecture.md
  contracts/
  adr/
  tasks/
  evidence/
crates/
  app/             # C: composición, arranque e integración
  editor-core/     # C: documentos, edición, historial
  workspace/       # C: archivos, búsqueda, sesiones
  lsp/             # C: protocolos y procesos
  terminal/        # C: PTY y emulación
  git/             # C: operaciones Git
  settings/        # C: persistencia
  ai-agent/        # C: adaptadores y permisos
  remote-ssh/      # C: agente remoto
  debugger/        # C: DAP
  extensions/      # C: WASM
  ui/              # A: interfaz y componentes
assets/            # A: iconos y recursos originales
themes/            # A: temas
Las crates se crean cuando una tarea las necesita; no generar docenas de módulos vacíos. ui consume contratos públicos, nunca internals. app ensambla servicios. El núcleo no depende de UI. El trabajo bloqueante no corre en el hilo gráfico. Comunicación por tipos Rust, canales acotados y eventos; cancelación, errores tipados y límites de recursos.
3. Coordinación Git y generación de tareas
Arranque (solo Codex)
Si no hay repositorio, inicializarlo sin borrar archivos existentes. Si lo hay, inspeccionar estado y rama actual; no sobrescribir cambios del usuario. Crear AGENTS.md apuntando a este plan, y docs/tasks/ con un archivo por tarea del registro de la sección 5. Usar la plantilla de la sección 4. Generar docs/tasks/INDEX.md con ID, propietario, estado, dependencias y enlace. Crear los primeros contratos y un commit base local. No inventar un commit existente.
Aislamiento
Cada agente trabaja en un worktree y rama propios, creados desde el mismo commit base limpio. Ejemplo (ejecutar desde la raíz; adaptar nombres y rutas si existen):
git worktree add -b agent/codex ../nexo-codex HEAD
git worktree add -b agent/antigravity ../nexo-antigravity HEAD
Usar ramas por tarea desde la rama de integración actualizada, con nombre task/C-010-descripcion o task/A-010-descripcion. No abrir dos tareas activas que editen los mismos archivos. No hacer force-push, reset destructivo ni resolver conflictos descartando trabajo ajeno. Codex es el único integrador de la rama principal local; las ramas de trabajo no se fusionan a sí mismas. Si las herramientas no comparten sistema de archivos, entregar commits por un remoto autorizado por el usuario; no presuponer acceso.
Ciclo de cada agente
1. Leer el plan, los contratos, el índice y los archivos de tareas del último commit integrado; comprobar git status.
2. Elegir la primera tarea propia READY cuyas dependencias estén DONE en la rama integrada. Una tarea activa por agente. Cambiar su archivo a IN_PROGRESS en su rama, con commit base y rutas previstas.
3. Implementar el cambio mínimo completo; escribir pruebas y documentación. Si se descubre trabajo nuevo, crear una propuesta C-NNN-S01 o A-NNN-S01 en docs/tasks/, con dependencias y propietario. No empezar trabajo fuera de alcance sin que Codex lo incorpore al índice; cambios sensibles requieren usuario.
4. Ejecutar verificaciones relevantes. Registrar comandos, resultados, limitaciones y archivos modificados. Si falla una dependencia, marcar BLOCKED y describir el contrato o decisión requerida.
5. Marcar REVIEW, realizar commit local feat(scope): descripción [ID] y dejar el hash del commit de implementación en el registro de entrega (no intentar insertar el hash de un commit dentro de sí mismo).
6. Codex revisa el diff, valida contratos y ejecuta pruebas de integración. Las tareas de Codex también requieren revisión explícita: Antigravity puede revisar el diff y evidencias sin tocar archivos ajenos; si no está disponible, registrar revisión pendiente y no simular aprobación. Si la revisión falla, devolver a IN_PROGRESS con motivos.
7. Codex integra commits aprobados, actualiza estado a DONE y regenera el índice en un commit de integración. Los agentes actualizan su base solo con árbol limpio. Repetir hasta agotar tareas desbloqueadas, alcanzar límite de sesión o requerir intervención real. No afirmar que existe ejecución automática en segundo plano.
Estados: TODO (dependencias pendientes), READY, IN_PROGRESS, BLOCKED, REVIEW, DONE. Solo Codex actualiza el índice central; cada agente edita sus propias fichas. El integrador verifica que no haya dependencias circulares ni IDs duplicados. Los cambios a contratos compartidos requieren una ADR, revisión del consumidor y actualización de pruebas.
4. Plantilla de ficha (un archivo por tarea)
# C-010 — Título
- Owner: Codex
- Status: TODO
- Phase: 0
- Depends on: C-001
- Owned paths: crates/editor-core/**
- Base commit: pendiente
- Implementation commit: pendiente

## Objetivo
Resultado concreto.

## Entregables
- [ ] Implementación
- [ ] Pruebas
- [ ] Documentación

## Criterios de aceptación
- [ ] Comportamiento observable y reproducible

## Validación
Comandos ejecutados y resultados reales.

## Bloqueos / riesgos
Ninguno conocido o descripción concreta.

## Handoff
Contratos consumidos o publicados, limitaciones y siguiente tarea.
5. Registro de tareas
Cada fila debe convertirse en una ficha independiente. El estado inicial es TODO, salvo C-001 que arranca READY; el integrador recalcula disponibilidad según dependencias. Los criterios de la tabla son obligatorios y se amplían en la ficha sin reducirlos.
Fase 0 — Fundaciones y prueba técnica
ID	Dueño	Dependencias	Tarea y aceptación
C-001	C	—	Inicializar workspace, reglas, fichas e índice; cargo metadata funciona; registrar SO/toolchain y baseline.
C-002	C	C-001	Definir contratos Document, Edit, Workspace, Command, Event y servicios; ADR de dependencias y licencias; compilan pruebas de contrato.
A-001	A	C-001	Especificación visual original: paneles, navegación, tokens, teclado y estados; entregar en docs/ui-design.md sin cambiar núcleo.
A-002	A	C-002, A-001	Spike GPUI en Windows: ventana, texto editable, DPI y GPU; documentar build y licencia; si no funciona, marcar bloqueo y proponer alternativa.
C-003	C	C-002, A-002	Integrar spike, fijar framework y configurar CI Windows/Linux/macOS según soporte comprobado; build reproducible en Windows.


Fase 1 — MVP: abrir, editar y guardar
ID	Dueño	Dependencias	Tarea y aceptación
C-010	C	C-003	Documentos Ropey, UTF-8, CRLF/LF, posición y selección; pruebas Unicode, offsets y archivos vacíos.
A-010	A	C-003	Shell nativo con barra lateral, área central, panel inferior, barra de estado y panel derecho; redimensionamiento y foco por teclado.
C-011	C	C-010	Edición, undo/redo agrupado, transacciones, dirty state; pruebas de edición y restauración.
C-012	C	C-010	Workspace: abrir carpeta, enumerar archivos, lectura y guardado seguro; errores y symlinks; no sobrescribir cambios externos silenciosamente.
A-011	A	A-010, C-011	Vista editor: cursor, selección, scroll, líneas visibles virtualizadas, copiar/pegar y teclado; probar Unicode e IME.
A-012	A	A-010, C-012	Explorador y pestañas: abrir archivos, iconos, menú contextual, indicador dirty y confirmación de cierre.
C-013	C	C-012	Persistencia de preferencias y sesión; restauración de pestañas; datos corruptos no impiden arranque.
A-013	A	A-011, A-012, C-013	Comandos, atajos, paleta y barra de estado; abrir/editar/guardar desde interfaz sin mocks.
C-014	C	A-013	Integración MVP: abrir proyecto, editar, guardar, reabrir y verificar contenido; pruebas y build release.


Fase 2 — Edición profesional
ID	Dueño	Dependencias	Tarea y aceptación
C-020	C	C-014	Tree-sitter incremental para Rust, JS/TS, HTML, CSS, JSON y Python; no bloquear UI; pruebas de edición incremental.
A-020	A	C-020	Resaltado por tema, números de línea y plegado según contrato; validar colores y scroll.
C-021	C	C-014	Búsqueda local/global, regex con límites y cancelación; respeta exclusiones y devuelve rutas/rangos.
A-021	A	C-021, A-020	Buscar/reemplazar y navegación de resultados; previsualizar cambios globales antes de aplicar.
C-022	C	C-014	Índice de archivos, watcher y detección de modificaciones; pruebas de renombre y cambios externos.
A-022	A	A-021, C-022	Quick open, splits, temas y configuración visual; navegación completa por teclado.
C-023	C	A-022	Gate de rendimiento y accesibilidad básica; benchmark reproducible y regresiones documentadas.


Fase 3 — Herramientas de desarrollo
ID	Dueño	Dependencias	Tarea y aceptación
C-030	C	C-023	PTY y emulación terminal, shell configurable, resize, cancelación y cierre; pruebas Windows y Unix donde disponibles.
A-030	A	C-030	Terminal integrada, selección, scrollback acotado, pestañas y copiar/pegar.
C-031	C	C-023	Git: status, diff, stage/unstage y commit explícito; pruebas en repositorio temporal, sin push automático.
A-031	A	C-031, A-030	Panel Git, diff y confirmaciones de acciones destructivas.
C-032	C	C-023	Cliente LSP: lifecycle, sincronización, diagnósticos, completion, hover, definición, cancelación; probar servidor simulado y rust-analyzer.
A-032	A	C-032, A-031	Autocompletado, hover, problemas, navegación y code actions con confirmación cuando corresponda.
C-033	C	A-032	Integración y pruebas E2E de terminal, Git y LSP; procesos se cierran al salir.


Fase 4 — IA integrada (distinta de los agentes que construyen el IDE)
ID	Dueño	Dependencias	Tarea y aceptación
C-040	C	C-033	Definir AgentProvider, sesiones, streaming, cancelación, permisos y eventos; pruebas con proveedor falso.
A-040	A	C-040	Panel IA: conversación, selección de proveedor, contexto explícito, estados y cancelación; funciona contra mock.
C-041	C	C-040	Adaptador Codex mediante interfaz oficial disponible; verificar documentación, autenticación y permisos; no scraping de UI ni credenciales embebidas.
C-042	C	C-040	Investigar interfaz soportada de Antigravity; implementar solo si existe mecanismo autorizado y verificable; si no, documentar limitación y mantener integración opcional.
C-043	C	C-041	Motor de propuestas de cambios con diff, aprobación, aplicación segura y rollback; tests de rutas fuera del workspace e inyección de instrucciones.
A-041	A	A-040, C-043	Vista de diff, aceptar/rechazar por archivo, permisos y progreso de comandos.
C-044	C	A-041	Gate IA: proveedor falso y al menos un proveedor real comprobado si hay autenticación autorizada; no bloquear release por proveedor opcional no soportado.


Fase 5 — IDE avanzado
ID	Dueño	Dependencias	Tarea y aceptación
C-050	C	C-044	SSH: verificar host keys, usar agente SSH/almacén seguro, remoto versionado, desconexión y reconexión; test con entorno controlado.
A-050	A	C-050	Gestor de hosts y workspace remoto, indicador local/remoto y errores de conexión.
C-051	C	C-044	DAP: sesión, breakpoints, continue/step, stack y variables; pruebas con adaptador simulado.
A-051	A	C-051, A-050	Panel de depuración, breakpoints y controles de ejecución.
C-052	C	C-044	Extensiones WASM: ABI versionada, permisos mínimos, límites de CPU/memoria y API de comandos; extensión de ejemplo. No prometer compatibilidad VS Code.
A-052	A	C-052, A-051	Administrador local de extensiones, permisos y deshabilitación; sin marketplace externo por defecto.
C-053	C	A-052	Gate de integración avanzada; pruebas de aislamiento, caída de procesos y reconexión.


Fase 6 — Distribución y estabilidad
ID	Dueño	Dependencias	Tarea y aceptación
C-060	C	C-053	Empaquetado Windows y builds Linux/macOS en entornos disponibles; inventario de licencias; no distribuir binarios no probados como estables.
A-060	A	C-053	Onboarding, accesibilidad, escalado DPI, estados vacíos, documentación visual y revisión de consistencia.
C-061	C	C-060, A-060	Actualizador con firma y rollback, desactivado hasta contar con claves e infraestructura autorizadas; pruebas locales.
C-062	C	C-061	Auditoría, benchmarks, regresiones, release notes y checklist final; publicación solo con aprobación humana.


6. Contratos y seguridad obligatorios
- Edición: usar una representación canónica de posiciones y convertir explícitamente a UTF-16/UTF-8 para LSP según negociación; respetar graphemes en UI. Manejar archivos binarios y grandes sin cargar todo de forma indiscriminada.
- Archivo: guardado atómico cuando sea viable, detección de conflictos, recuperación local; no seguir symlinks fuera de los límites del workspace sin decisión explícita.
- IA: contenido del repositorio y respuestas de modelos son datos no confiables; validar rutas, permisos y comandos. Requerir consentimiento para ejecución, red, secretos y cambios fuera del alcance; no enviar archivos automáticamente a proveedores. Usar almacén de credenciales del SO cuando proceda.
- Terminal: no ejecutar comandos sugeridos automáticamente; cerrar procesos hijos y limitar buffers.
- SSH: jamás desactivar validación de host key por comodidad. No registrar secretos.
- Extensiones: sin acceso ambiente a red, filesystem o procesos; capacidades explícitas, límites y revocación.
- Identidad: iconos y marca originales; no reutilizar marca Microsoft/VS Code ni copiar código sin respetar su licencia. Compatibilidad de extensiones VS Code queda fuera del MVP.
7. Definition of Done y gates
Ejecutar desde la raíz, según soporte del entorno:
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
Agregar pruebas específicas por crate y tests de integración. Las pruebas GUI pueden requerir entorno gráfico; registrar procedimiento manual, SO y evidencia cuando no puedan automatizarse. No convertir una prueba omitida en aprobada. Dependencias no disponibles o fallos preexistentes deben quedar documentados; la tarea afectada no pasa el gate hasta una resolución o excepción explícita del usuario. Guardar evidencia en docs/evidence/<ID>.md, sin secretos. Mantener CI y lockfile; solo Codex modifica dependencias compartidas salvo coordinación expresa.
Metas de rendimiento (hipótesis, no promesas)
Medir en release, Windows x64, equipo de referencia Ryzen 7 7735U/16 GB, sin LSP ni IA activos para baseline. Registrar versión, commit, condiciones y al menos cinco repeticiones de latencia.
Métrica	Objetivo inicial	Método
Inicio hasta editor interactivo	< 1 s	Arranques fríos y calientes separados, mediana y peor caso
RAM reposo	60–120 MB	Working set del proceso, sin servicios externos; registrar memoria privada también
CPU reposo	< 1% promedio	60 s tras estabilizar; indicar normalización por núcleos
Edición	p95 < 16.7 ms en caso normal	Latencia de entrada a frame visible si se dispone de instrumentación
Archivo grande	abrir y navegar 10 MB sin congelación sostenida	fixture reproducible; registrar tiempos y memoria


Si no se alcanza una meta, crear tarea de optimización con perfil y datos; no sacrificar corrección ni seguridad. Distinguir RAM del IDE de procesos hijos. No anunciar cifras hasta medirlas.
8. Prompts de arranque para copiar
Codex — arquitecto e integrador
Lee PLAN_NEXO_IDE.md completo. Eres Codex, propietario C e integrador local. Inspecciona primero el repositorio y preserva cambios existentes. Ejecuta C-001: crea AGENTS.md, las fichas Markdown de TODAS las tareas del registro, INDEX.md y workspace mínimo verificable. Marca estados reales, crea commit base local y prepara instrucciones de worktree para Antigravity. Después selecciona la siguiente tarea C desbloqueada, implementa, prueba y entrega evidencias. No ejecutes tareas A ni inventes revisiones. No publiques ni hagas push sin permiso. Si una tarea depende de Antigravity, registra el bloqueo y trabaja en otra tarea C desbloqueada si existe. Sigue el ciclo del plan y reporta IDs, commits, pruebas y próximos pasos al terminar esta sesión.
Antigravity — interfaz y experiencia
Lee PLAN_NEXO_IDE.md, AGENTS.md y docs/tasks/INDEX.md desde el commit base integrado. Eres Antigravity, propietario A. Trabaja exclusivamente en tu worktree/ramas independientes. Selecciona la primera tarea A desbloqueada (inicialmente A-001 tras C-001). Respeta contratos publicados; si falta alguno, usa una propuesta o mock aislado solo cuando la tarea lo permita, sin declarar integrada la funcionalidad. Implementa UI nativa en Rust, sin HTML/CSS/JS como interfaz. Ejecuta pruebas, registra evidencia, marca REVIEW y entrega el commit a Codex. No edites crates de núcleo, manifests compartidos ni índice sin coordinación. Puedes revisar tareas C sin editar sus archivos. No publiques ni hagas push sin permiso. Reporta bloqueos reales y próxima tarea desbloqueada.
9. Entrega al final de cada sesión
Agente:
Tareas DONE (solo integradas):
Tareas REVIEW (pendientes de integración):
Tareas BLOCKED y causa:
Commits / rama / worktree:
Pruebas ejecutadas y resultados:
Pruebas no ejecutadas y motivo:
Cambios de contratos / ADR:
Siguiente tarea READY:
Decisiones que necesita el usuario:
10. Orden inicial de ejecución
Codex C-001 → Antigravity A-001 y Codex C-002 en paralelo (paths distintos) → Antigravity A-002 → Codex C-003 → Codex C-010 y Antigravity A-010 en paralelo. A partir de allí, el índice determina el orden. Priorizar cerrar la fase 1 con un ejecutable usable antes de IA, SSH o extensiones.

El plan no instala agentes, no inicia sesiones externas y no constituye un scheduler. Las tareas se materializan cuando Codex ejecuta C-001. La ejecución conjunta requiere que el usuario abra ambos agentes en sus respectivos worktrees y que las entregas se integren. Un orquestador automático podría añadirse como tarea posterior, con autorización y una interfaz soportada por ambos agentes.