# Contrato propuesto de cliente LSP

C-032 ensambla un adaptador que implementa el futuro puerto LanguageService entre editor y servidores. App controla el ciclo de vida. GPUI trabaja con tipos canónicos de Nexo y solicitudes asíncronas. Los tipos JSON-RPC y los de lsp-types quedan dentro de crates/lsp. Al abrir workspace se conserva el arranque inerte hasta que un lenguaje habilitado y un ejecutable configurado requieran una sesión.

| Operación del puerto | Semántica propuesta |
| --- | --- |
| Abrir, cambiar y cerrar documento | Documento, ruta de workspace y revisión monotónica. El trabajador ordena didOpen, didChange y didClose por servidor. Ante una brecha encola una resincronización según la capacidad negociada. |
| Completion, hover y definición | Solicitud opaca, documento, revisión, posición UTF-8 y cancelación. Resolver el punto contra la instantánea exacta; descartar respuestas de un documento, generación o revisión obsoletos. |
| Diagnósticos | Colección acotada por documento. La publicación versionada se coteja con la revisión asociada. Si el servidor omite la versión, el resultado se invalida al editar y no sirve como condición para aplicar cambios. |
| Apagado | Detener nuevas solicitudes, enviar shutdown y exit con plazo, cerrar stdio y recoger al proceso y sus descendientes. |

Posiciones del editor en bytes UTF-8, con finales de línea canónicos del documento. El adaptador negocia positionEncoding, aplica UTF-16 por defecto cuando el servidor no anuncia otra y valida límites de línea, límites de carácter y rangos antes de convertir. Conserva generaciones de servidor por workspace. Por defecto los URI fuera del workspace se pueden informar como externos y se abren únicamente mediante la política de navegación de Nexo. Las respuestas de edición requieren revisión, confinamiento de ruta y confirmación del usuario conforme al flujo A-032.

Stdio con Content-Length medido en bytes. Definir límites independientes para cabeceras, cuerpo, stderr retenido, solicitudes en vuelo y diagnósticos. Una respuesta cancelada puede llegar tarde y se descarta por ID y generación. La cola de comandos ofrece rechazo explícito por saturación. La cancelación no depende de que una cola saturada se libere. Lanzar ejecutables por ruta y argumentos estructurados con directorio del workspace. La configuración de Angular y TypeScript será explícita por servidor y proyecto, sin instalación automática.

Dependencias candidatas. lsp-types 0.97.0 para DTO y mensajes tipados. Tokio 1.54.1 y serde_json 1.0.154 ya están en Cargo.lock; usar solo las características de proceso, I/O, sincronización y tiempo necesarias. Mantener la resolución de dependencias y licencias en C-032, tras validar versiones de servidor y compatibilidad. El transporte compartido podrá servir a TypeScript y Angular con capacidades negociadas por instancia.

Pruebas del servidor simulado. Framing fragmentado, mensajes excesivos, salida inesperada y muerte del servidor, cancelación tardía, reapertura, posiciones Unicode y CRLF, cambios fuera de orden y liberación del proceso. Validar luego rust-analyzer y un workspace Angular con TypeScript, plantilla externa y diagnóstico navegable desde el editor.

[Especificación LSP 3.17](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/) · [lsp-types 0.97.0](https://docs.rs/lsp-types/0.97.0/lsp_types/)

## Primera tanda web

| Lenguajes | Adaptador candidato y aceptación inicial |
| --- | --- |
| TypeScript y JavaScript | typescript-language-server con TypeScript del proyecto. Comprobar diagnósticos, completion y definición entre archivos. |
| HTML y CSS | Servidores HTML y CSS de vscode-langservers-extracted. Comprobar completion y diagnósticos en archivos independientes. |
| Angular | @angular/language-server compatible con el proyecto. Comprobar app.ts con templateUrl hacia app.html, diagnóstico en plantilla, completion de bindings y navegación al componente. |

Usar un servidor por familia y workspace, con ejecutables y argumentos configurados. Resolver plantillas Angular en el contexto de su proyecto y evitar diagnósticos duplicados entre HTML y Angular. Empezar por el servidor simulado y pasar después a los servidores reales. C-023 sigue siendo la dependencia de implementación de C-032.

[Servidor TypeScript y JavaScript](https://github.com/typescript-language-server/typescript-language-server) · [Servidores HTML y CSS](https://github.com/hrsh7th/vscode-langservers-extracted) · [Angular Language Service](https://github.com/angular/vscode-ng-language-service)

Para Angular, validar navegación desde templateUrl hacia la plantilla externa y desde una expresión de plantilla a la definición de la propiedad en el componente. Validar también completion en interpolaciones y bindings, diagnósticos de tipos con rango exacto y hover de símbolos. El caso de prueba debe usar una plantilla externa en un proyecto real y distinguir los resultados de Angular de la asistencia HTML genérica.

## Coordinación con Antigravity

C-032-S04, C-032-S05 y C-032-S06 están DONE. C-032-S07 aportó la prueba con Angular real y sigue en REVIEW. Para llegar a A-032, C-023 habilita el ensamblaje de C-032. El ensamblaje debe conectar perfiles explícitos al trabajador, asociar documentos y tickets al workspace activo y cancelar sus sesiones al cerrarlo. A-032 depende de C-032 según su ficha. C-033 valida el conjunto con A-031.

Para el cableado visual, confirmar con Antigravity el dueño y turno de edición de crates/ui/src/gpui_shell.rs y crates/ui/src/editor.rs antes de reservar. La tarea de UI debe incluir las rutas exactas que vaya a editar. Si la composición requiere un cambio de Codex en alguna de ellas, registrar antes el traspaso de esa ruta en una ficha y esperar a que quede libre. Codex prepara el servicio y su composición en app; Antigravity conserva la interacción de completion, hover, diagnósticos y navegación en GPUI. crates/lsp/src/editor.rs pertenece al adaptador de Codex.

Verificar en el editor que completion se aplica a la revisión vigente y admite undo, que hover se oculta al cambiar de documento o revisión, que el diagnóstico subraya y navega al rango correcto, y que definición enfoca el documento y rango de destino. Incluir Unicode, cancelación y cambio de pestaña. Usar los casos del adaptador de C-032-S04 y el flujo Angular de C-032-S03 como entradas de integración.
