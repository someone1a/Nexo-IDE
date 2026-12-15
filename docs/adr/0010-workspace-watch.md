# 0010 — Actualizaciones externas del árbol de trabajo

Estado propuesto para C-022-S04. La revisión de consumo corresponde a Antigravity.

DesktopWorkspace ofrece una observación optativa de WorkspaceBackend que reutiliza el watcher y su canal acotado. La comparación de instantáneas y la lista para Quick Open se calculan en segundo plano. El índice conserva también los directorios para detectar carpetas vacías. Al fallar un escaneo se conserva la última instantánea válida.

GPUI toma el último evento del workspace activo, refresca las ramas raíz o expandidas afectadas mediante las lecturas existentes y reemplaza la lista de Quick Open si cambiaron los archivos. Conserva la expansión, las rutas seleccionadas y el estado de las pestañas. Los cambios de contenido del disco siguen sujetos a las guardas de guardado existentes. Al cerrar la vista o cambiar de workspace se suelta la observación y se descartan respuestas de la generación anterior.
