# 0011 — Consumir el índice de rutas del workspace

Estado propuesto. Los tipos de contexto y sugerencia se comparten en el contrato de explorador. WorkspaceBackend::complete_path es optativo y se consulta fuera de GPUI. None indica que aún no hay una instantánea utilizable.

El backend de escritorio conserva una referencia a la última instantánea válida del watcher de C-022-S04 y delega la consulta a FileIndex::complete_path de C-028. Clona la referencia bajo el bloqueo y resuelve la ruta después de soltarlo. Esta operación no arranca LSP ni abre archivos. La interfaz de A-028 deberá cotejar workspace, documento, revisión y rango antes de aplicar la sugerencia. La revisión del consumidor forma parte de la aceptación.
