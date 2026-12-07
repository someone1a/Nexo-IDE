# Prioridades para desarrollo web cotidiano

1. Cerrar A-020 con recuperación automática de resaltado y mediciones reproducibles. Mantener el modo para archivos grandes como seguimiento separado.
2. Antigravity toma A-012-S01 para iconos de archivos; después A-010-S01 para bienvenida. Reutilizar el mapa de iconos y la vista vacía. Limitar el pulido de Developer Preview a consistencia de los tres temas, foco, contraste, estados vacíos y mensajes accionables. C-025 puede avanzar en paralelo con iconos para habilitar A-025, proyectos recientes, tras la bienvenida.
3. Evaluar el alcance opcional de [Nexo Formatter](NEXO_FORMATTER.md) para HTML, CSS, JavaScript y TypeScript. C-024 puede avanzar mientras Antigravity tiene rutas disjuntas. A-024 depende del contrato y de A-020.
4. A-026 añade indentación automática, pares, etiquetas y Ctrl+/. A-027 añade Emmet para HTML y CSS.
5. Retomar terminal integrada en C-030/A-030. C-034/A-034 cubren Live Server. Reutilizar C-032/A-032 para autocompletado y diagnósticos, evaluar integración de linters según los proveedores y reutilizar C-031/A-031 para Git. Mantener las dependencias del índice.

Codex conserva la arquitectura, seguridad, auditoría e integración. Antigravity desarrolla la interfaz y las funcionalidades asignadas. Copilot aporta revisión independiente. Las reservas exactas permiten paralelizar rutas disjuntas. Los manifiestos, contratos, lockfile y compilaciones se coordinan antes de tocarlos.
