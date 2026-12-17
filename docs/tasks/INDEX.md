# Índice de tareas

Una ficha está READY cuando sus dependencias de implementación están DONE. Los gates de producción se indican en las fichas. La prioridad inmediata está en [el hito Angular](NEXO_WEB_WORKFLOW.md).

| ID | Propietario | Estado | Dependencias | Fase |
| --- | --- | --- | --- | --- |
| [C-001](C-001.md) | Codex | DONE | — | 0 |
| [C-001-S01](C-001-S01.md) | Codex | REVIEW | [C-001](C-001.md) | 0 |
| [C-002](C-002.md) | Codex | DONE | [C-001](C-001.md) | 0 |
| [A-001](A-001.md) | Antigravity | DONE | [C-001](C-001.md) | 0 |
| [A-002](A-002.md) | Antigravity | DONE | [C-002](C-002.md), [A-001](A-001.md) | 0 |
| [C-002](C-002.md), [A-001](A-001.md) | 0 |
| [C-003](C-003.md) | Codex | DONE | [C-002](C-002.md), [A-002](A-002.md) | 0 |
| [C-002](C-002.md), [A-002](A-002.md) | 0 |
| [C-010](C-010.md) | Codex | DONE | [C-003](C-003.md) | 1 |
| [A-010](A-010.md) | Antigravity | DONE | [C-003](C-003.md) | 1 |
| [A-010-S01](A-010-S01.md) | Antigravity | DONE | [C-014](C-014.md) | 2 |
| [C-011](C-011.md) | Codex | DONE | [C-010](C-010.md) | 1 |
| [C-012](C-012.md) | Codex | DONE | [C-010](C-010.md) | 1 |
| [A-011](A-011.md) | Antigravity | DONE | [A-010](A-010.md), [C-011](C-011.md) | 1 |
| [A-012](A-012.md) | Antigravity | DONE | [A-010](A-010.md), [C-012](C-012.md) | 1 |
| [A-012-S01](A-012-S01.md) | Antigravity | DONE | [A-012](A-012.md) | 2 |
| [C-013](C-013.md) | Codex | DONE | [C-012](C-012.md) | 1 |
| [C-013-S01](C-013-S01.md) | Codex | DONE | [A-012](A-012.md), [C-013](C-013.md) | 1 |
| [A-013](A-013.md) | Antigravity | DONE | [A-011](A-011.md), [A-012](A-012.md), [C-013](C-013.md) | 1 |
| [C-014](C-014.md) | Codex | DONE | [A-013](A-013.md) | 1 |
| [C-014-S01](C-014-S01.md) | Codex | REVIEW | — | 1 |
| [C-020](C-020.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [C-020-S01](C-020-S01.md) | Codex | DONE | [C-020](C-020.md) | 2 |
| [A-020](A-020.md) | Antigravity | REVIEW | [C-020](C-020.md) | 2 |
| [A-020-S01](A-020-S01.md) | Antigravity | TODO | [A-020](A-020.md) | 2 |
| [C-021](C-021.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [A-021](A-021.md) | Antigravity | DONE | [C-021](C-021.md) | 2 |
| [A-021-S01](A-021-S01.md) | Antigravity | DONE | [C-021](C-021.md) | 2 |
| [A-021-S02](A-021-S02.md) | Antigravity | READY | [A-021](A-021.md) | 2 |
| [C-021-S01](C-021-S01.md) | Codex | REVIEW | [C-021](C-021.md), [A-021-S01](A-021-S01.md) | 2 |
| [C-022](C-022.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [C-022-S01](C-022-S01.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [C-022-S02](C-022-S02.md) | Codex | DONE | [C-022-S01](C-022-S01.md) | 2 |
| [C-022-S03](C-022-S03.md) | Codex | REVIEW | [C-022-S02](C-022-S02.md) | 2 |
| [C-022-S04](C-022-S04.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [A-022-S01](A-022-S01.md) | Antigravity | DONE | [C-022-S01](C-022-S01.md) | 2 |
| [A-022](A-022.md) | Antigravity | DONE | [A-021](A-021.md), [C-022](C-022.md) | 2 |
| [C-023-S01](C-023-S01.md) | Codex | REVIEW | [C-014](C-014.md) | 2 |
| [C-023-S02](C-023-S02.md) | Codex | REVIEW | [C-014](C-014.md) | 2 |
| [C-023-S03](C-023-S03.md) | Codex | REVIEW | [C-014](C-014.md) | 2 |
| [C-023-S04](C-023-S04.md) | Codex | TODO | [C-023](C-023.md) | 2 |
| [C-023](C-023.md) | Codex | READY | [A-022](A-022.md) | 2 |
| [C-024](C-024.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [C-024-S01](C-024-S01.md) | Codex | DONE | [C-024](C-024.md) | 2 |
| [C-024-S02](C-024-S02.md) | Codex | REVIEW | [C-024-S01](C-024-S01.md) | 2 |
| [A-024](A-024.md) | Antigravity | REVIEW | [C-024](C-024.md) | 2 |
| [C-025](C-025.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [C-025-S01](C-025-S01.md) | Codex | REVIEW | [C-025](C-025.md) | 2 |
| [A-025](A-025.md) | Antigravity | REVIEW | [C-025](C-025.md), [A-010-S01](A-010-S01.md) | 2 |
| [A-026](A-026.md) | Antigravity | DONE | [C-020](C-020.md) | 2 |
| [A-026-S01](A-026-S01.md) | Antigravity | DONE | [A-026](A-026.md) | 2 |
| [A-027-S01](A-027-S01.md) | Antigravity | DONE | [C-020](C-020.md) | 2 |
| [A-027](A-027.md) | Antigravity | DONE | [A-026](A-026.md), [A-027-S01](A-027-S01.md) | 2 |
| [A-027-S02](A-027-S02.md) | Antigravity | DONE |[A-027](A-027.md), [A-028](A-028.md) | 2 |
| [A-027-S03](A-027-S03.md) | Antigravity | READY | [A-027-S02](A-027-S02.md) | 2 |
| [C-028](C-028.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [C-028-S01](C-028-S01.md) | Codex | DONE | [C-014](C-014.md) | 2 |
| [A-028](A-028.md) | Antigravity | DONE | [C-028](C-028.md), [C-022-S04](C-022-S04.md), [C-028-S01](C-028-S01.md) | 2 |
| [C-030](C-030.md) | Codex | DONE | [C-014](C-014.md) | 3 |
| [C-030-S01](C-030-S01.md) | Codex | REVIEW | [C-014](C-014.md) | 3 |
| [A-030](A-030.md) | Antigravity | REVIEW | [A-010](A-010.md) | 3 |
| [A-030-S01](A-030-S01.md) | Antigravity | DONE | [A-010](A-010.md) | 3 |
| [C-030-S02](C-030-S02.md) | Codex | DONE | [C-014](C-014.md) | 3 |
| [C-031-S01](C-031-S01.md) | Codex | REVIEW | [C-014](C-014.md) | 3 |
| [C-031-S02](C-031-S02.md) | Codex | REVIEW | [C-014](C-014.md) | 3 |
| [C-031](C-031.md) | Codex | TODO | [C-023](C-023.md) | 3 |
| [A-031](A-031.md) | Antigravity | TODO | [C-031](C-031.md), [A-030](A-030.md) | 3 |
| [C-032-S01](C-032-S01.md) | Codex | DONE | [C-014](C-014.md) | 3 |
| [C-032-S02](C-032-S02.md) | Codex | DONE | [C-014](C-014.md) | 3 |
| [C-032-S03](C-032-S03.md) | Codex | DONE | [C-032-S01](C-032-S01.md), [C-032-S02](C-032-S02.md) | 3 |
| [C-032-S04](C-032-S04.md) | Codex | DONE | [C-032-S01](C-032-S01.md), [C-032-S02](C-032-S02.md) | 3 |
| [C-032-S05](C-032-S05.md) | Codex | DONE | [C-032-S02](C-032-S02.md) | 3 |
| [C-032-S06](C-032-S06.md) | Codex | DONE | [C-032-S02](C-032-S02.md) | 3 |
| [C-032-S07](C-032-S07.md) | Codex | REVIEW | [C-032-S03](C-032-S03.md), [C-032-S05](C-032-S05.md), [C-032-S06](C-032-S06.md) | 3 |
| [C-032](C-032.md) | Codex | TODO | [C-023](C-023.md) | 3 |
| [A-032](A-032.md) | Antigravity | TODO | [C-032](C-032.md) | 3 |
| [C-033-S01](C-033-S01.md) | Codex | REVIEW | [C-014](C-014.md) | 3 |
| [C-033-S02](C-033-S02.md) | Codex | REVIEW | [C-014](C-014.md) | 3 |
| [C-033-S03](C-033-S03.md) | Codex | REVIEW | [A-030-S01](A-030-S01.md), [C-014](C-014.md) | 3 |
| [C-033](C-033.md) | Codex | TODO | [C-023](C-023.md), [C-030](C-030.md), [A-030](A-030.md), [A-031](A-031.md), [A-032](A-032.md) | 3 |
| [C-034](C-034.md) | Codex | DONE | [C-014](C-014.md) | 3 |
| [C-034-S01](C-034-S01.md) | Codex | DONE | [C-022](C-022.md) | 3 |
| [C-034-S02](C-034-S02.md) | Codex | DONE | [C-014](C-014.md) | 3 |
| [C-034-S03](C-034-S03.md) | Codex | DONE | [C-034-S02](C-034-S02.md) | 3 |
| [A-034](A-034.md) | Antigravity | DONE | [C-034](C-034.md) | 3 |
| [C-040](C-040.md) | Codex | TODO | [C-033](C-033.md) | 4 |
| [A-040](A-040.md) | Antigravity | TODO | [C-040](C-040.md) | 4 |
| [C-041](C-041.md) | Codex | TODO | [C-040](C-040.md) | 4 |
| [C-042](C-042.md) | Codex | TODO | [C-040](C-040.md) | 4 |
| [C-043](C-043.md) | Codex | TODO | [C-041](C-041.md) | 4 |
| [A-041](A-041.md) | Antigravity | TODO | [A-040](A-040.md), [C-043](C-043.md) | 4 |
| [C-044](C-044.md) | Codex | TODO | [A-041](A-041.md) | 4 |
| [C-050](C-050.md) | Codex | TODO | [C-044](C-044.md) | 5 |
| [A-050](A-050.md) | Antigravity | TODO | [C-050](C-050.md) | 5 |
| [C-051](C-051.md) | Codex | TODO | [C-044](C-044.md) | 5 |
| [A-051](A-051.md) | Antigravity | TODO | [C-051](C-051.md), [A-050](A-050.md) | 5 |
| [C-052](C-052.md) | Codex | TODO | [C-044](C-044.md) | 5 |
| [A-052](A-052.md) | Antigravity | TODO | [C-052](C-052.md), [A-051](A-051.md) | 5 |
| [C-053](C-053.md) | Codex | TODO | [A-052](A-052.md) | 5 |
| [C-060](C-060.md) | Codex | TODO | [C-053](C-053.md) | 6 |
| [A-060](A-060.md) | Antigravity | TODO | [C-053](C-053.md) | 6 |
| [A-060-S01](A-060-S01.md) | Antigravity | REVIEW | [C-014](C-014.md) | 2 |
| [A-060-S02](A-060-S02.md) | Antigravity | REVIEW | [C-014](C-014.md) | 2 |
| [C-060-S01](C-060-S01.md) | Codex | REVIEW | [C-014](C-014.md) | 2 |
| [C-061](C-061.md) | Codex | TODO | [C-060](C-060.md), [A-060](A-060.md) | 6 |
| [C-062](C-062.md) | Codex | TODO | [C-061](C-061.md) | 6 |

## Roadmap posterior al MVP

- [Desarrollo web cotidiano](NEXO_WEB_WORKFLOW.md) — prioridades, experiencia de edición y flujos de trabajo.

- [Nexo Formatter](NEXO_FORMATTER.md) — proveedores y contrato de formato.

- [Nexo EDU](NEXO_EDU.md) — línea estratégica posterior a la terminal integrada.

- [Nexo AI Bridge](NEXO_AI_BRIDGE.md) — estrategia de proveedores e integración oficial con GitHub Copilot para la fase de IA.

- [Developer Preview 0.1.0](DEVELOPER_PREVIEW_010.md) — hito de distribución privada para Windows x64.

- [Nexo Extension Bridge](NEXO_EXTENSION_BRIDGE.md) — alcance estratégico de las fases 5 y 6 y su evolución posterior.

- [Mejoras futuras del sistema de coordinación](../evidence/COORDINATION_INCIDENT_001.md#mejoras-futuras-del-protocolo) — seguimiento del incidente 001 posterior al MVP.

## Gates de edición web

La integración funcional de A-026 en main requiere C-020 DONE, aprobación independiente del delta y verificación del manifiesto de Submit. Este criterio sustituye el requisito previo de A-020 DONE para integrar A-026. La validación de producción de A-020 conserva su estado y sus pruebas pendientes. La distribución sigue los gates de [Developer Preview](DEVELOPER_PREVIEW_010.md#integración-validación-y-autorización).
