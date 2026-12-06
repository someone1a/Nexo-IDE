# ADR 0003 — Mutaciones confinadas en el explorador de Windows

Fecha: 2026-12-05. Propuesta de integración para revisión del consumidor.

## Decisión

Publicar un servicio aditivo de solicitudes y resultados tipados bajo `nexo_contracts::explorer`. Reutilizar `DesktopWorkspace` y el mutex de escrituras de `WorkspaceFiles`. Mantener las dependencias gráficas fuera del núcleo.

En Windows, fijar los directorios ascendentes con handles que no comparten permiso de eliminación. Rechazar puntos de reanálisis y verificar el nombre normalizado de las entradas abiertas. Crear con disposición exclusiva respecto del handle del padre. Para modificar una entrada existente, cotejar su identidad y versión usando un handle que bloquea escrituras y eliminación competidoras, y renombrar desde ese mismo handle sin permiso para reemplazar un destino. El soporte de mutaciones queda acotado al escritorio Windows en esta entrega.

Quitar del proyecto conserva un archivo o un directorio completo en una ruta reservada del mismo padre. La API de papelera por ruta no ofrece aquí las mismas garantías de identidad que el handle del objeto. Se requiere una decisión explícita del usuario para quitar una entrada, y el proveedor nunca cambia a borrado permanente.

Se usa `windows-sys` 0.61 ya resuelto en el lockfile. Las llamadas nativas quedan acotadas al módulo de mutaciones. [NtCreateFile](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntcreatefile) · [FILE_RENAME_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info)

## Validación y coordinación

Probar el adaptador de producción sobre un directorio temporal real, incluidos nombres de Windows, casing, cambios externos, destinos ocupados, junctions y recuperación. El lanzamiento y el contrato existente de WorkspaceBackend siguen compilando de forma independiente. C-022-S01 requiere revisión de Antigravity y A-022-S01 coordina la conexión al shell y verifica la protección y la reconciliación de documentos en la interfaz.
