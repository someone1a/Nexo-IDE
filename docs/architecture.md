# Arquitectura inicial

Rust estable y workspace Cargo. `crates/app` es la raíz de composición. Las crates de núcleo y UI se agregarán cuando una tarea las necesite. Windows x64 es el primer entorno de verificación. El soporte para otros sistemas y la selección de UI nativa se validan en A-002 y C-003.

## Coordinación local

Ambos agentes trabajan en la carpeta principal sobre main, con reservas de tarea y archivos exactos. [El protocolo de coordinación](coordination.md) describe la exclusión mutua, la recuperación y la entrega centralizada a Codex.

El primer trabajo paralelo, tras aprobar e integrar C-001, es C-002 para Codex y A-001 para Antigravity. C-002 publica contratos y A-001 entrega la especificación visual en `docs/ui-design.md`.
