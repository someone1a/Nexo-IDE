# Nexo IDE

Lee [el plan maestro](PLAN_NEXO_IDE.md), [la coordinación local](docs/coordination.md), el [índice](docs/tasks/INDEX.md) y los [contratos](docs/contracts/README.md) antes de modificar archivos.

- Codex es propietario de arquitectura, núcleo, protocolos, seguridad, integración, pruebas y empaquetado. Solo Codex escribe en Git, integra en main y actualiza el índice.
- Antigravity es propietario de UI nativa, interacción, accesibilidad, UX, `crates/ui/`, `assets/` y `themes/`. Puede revisar cambios de Codex sin editar los archivos de su entrega.
- Ambos agentes trabajan en `C:\Users\carra\Desktop\Nexo-IDE` sobre `main`. Antes de toda escritura, ejecuta `tools/coordination.ps1 Reserve` para una tarea propia READY y sus rutas exactas. Usa `Extend` para nuevas rutas y `Renew` antes del vencimiento. Una reserva por agente. Si vence o pierdes el token, detén las escrituras y contacta a Codex.
- Usa `List` para conocer las reservas y coordina manifiestos, lockfile, contratos y configuración compartida con Codex. Las pruebas y formateadores deben respetar las rutas reservadas.
- Registra pruebas y resultados en `docs/evidence/<ID>.md`. Pon la ficha en REVIEW y congela la entrega con `Submit`. Codex realiza el commit acotado. Solo marca DONE tras revisión independiente cuando corresponda e integración.
- Ambos agentes pueden usar Git de lectura. Cambios de rama, staging manual y operaciones globales quedan fuera del flujo concurrente. Preserva cambios ajenos. No publiques ni hagas push sin autorización.
