# Verificación de las operaciones del explorador

Inspección de solo lectura de 7319179, el 5 de diciembre de 2026, a partir del hallazgo del usuario en el release de producción.

- WorkspaceFiles expone apertura de raíz, listado, lectura y guardado de archivos abiertos. La creación de staging y el renombrado interno de guardado sirven para publicación y recuperación. WorkspaceBackend y el adaptador DesktopWorkspace carecen de operaciones de creación, renombrado y borrado para el explorador.
- El menú contextual de filas en crates/ui/src/gpui_shell.rs ofrece abrir o expandir, recargar carpeta y copiar la ruta relativa. El encabezado carece de botones para crear archivos y carpetas.
- A-012 ya cubre el explorador, pestañas y el menú existente. A-022 cubre Quick Open, splits, temas y configuración visual. C-022 cubre indexación, watcher y detección de cambios externos, incluidas pruebas de renombres externos.
- Se registran C-022-S01 para disco, contrato y pruebas y A-022-S01 para UI y validación de producción. Las fichas empiezan en TODO y se ordenan después de C-014. La reserva A-013 se conserva.

El registro es documental. La validación funcional se realizará en las dos fichas.
