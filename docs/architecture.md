# Arquitectura inicial

Rust estable y workspace Cargo. `crates/app` es la raíz de composición. Las crates de núcleo y UI se agregarán cuando una tarea las necesite. Windows x64 es el primer entorno de verificación. El soporte para otros sistemas y la selección de UI nativa se validan en A-002 y C-003.

## Coordinación local

`main` es la rama de integración. La misma base local de C-001 sirve para los worktrees de ambos agentes. Desde la raíz, una vez registrado el commit base y con las rutas libres:

```powershell
git worktree add -b agent/codex ../nexo-codex <commit-base>
git worktree add -b agent/antigravity ../nexo-antigravity <commit-base>
git worktree list
```

Abre cada agente en su worktree. Antes de iniciar una tarea, verifica que el árbol esté limpio y que todas sus dependencias estén DONE en `main`. Crea la rama de tarea desde esa base integrada con `git switch -c task/<ID>-<descripcion> main` dentro del worktree propio. Si los procesos no comparten el filesystem, espera un mecanismo de entrega autorizado por el usuario.

El primer trabajo paralelo, tras aprobar e integrar C-001, es C-002 para Codex y A-001 para Antigravity. C-002 publica contratos y A-001 entrega la especificación visual en `docs/ui-design.md`.
