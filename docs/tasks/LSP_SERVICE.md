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
