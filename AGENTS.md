# Nexo IDE

Lee completo [el plan maestro](PLAN_NEXO_IDE.md), el [índice](docs/tasks/INDEX.md) y los [contratos](docs/contracts/README.md) del último commit integrado antes de tocar el repositorio. El plan define el alcance, la propiedad y los gates.

- Codex es propietario de arquitectura, núcleo, protocolos, seguridad, integración, pruebas y empaquetado. Solo Codex integra en `main`, actualiza el índice y modifica dependencias compartidas salvo coordinación expresa.
- Antigravity es propietario de UI nativa, interacción, accesibilidad, UX, `crates/ui/`, `assets/` y `themes/`. Puede revisar cambios de Codex sin editar sus archivos.
- Cada agente usa su worktree y una sola rama activa `task/<ID>-<descripcion>` desde la base integrada limpia. Comprueba `git status` y toma la primera ficha propia READY con todas sus dependencias DONE. Registra base y rutas previstas en la ficha al pasar a IN_PROGRESS.
- Entrega pruebas ejecutadas, resultados y limitaciones en `docs/evidence/<ID>.md`. Marca REVIEW al entregar y registra el hash de implementación en un cambio posterior. Un agente distinto revisa los cambios de Codex. Solo Codex marca DONE después de aprobación e integración.
- Los cambios de contratos compartidos requieren ADR, revisión del consumidor y pruebas actualizadas. UI consume interfaces públicas y el núcleo no depende de UI.
- Preserva cambios ajenos. No hagas push, publiques releases, uses credenciales reales ni descartes cambios de otro agente. Registra bloqueos reales y propuestas nuevas según el plan.

Consulta [la arquitectura inicial](docs/architecture.md) para preparar el trabajo paralelo.
