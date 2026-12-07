# Proyectos recientes

El historial reside en un archivo independiente de las sesiones y preferencias. Guarda hasta veinte rutas canónicas en orden de uso. Las actualizaciones se serializan entre procesos cooperantes con un archivo de bloqueo y se publican mediante el mecanismo atómico existente. Si el archivo es inválido o de otra versión, la actualización conserva sus bytes y devuelve un error. Un bloqueo en uso devuelve `WouldBlock`.

El puente de escritorio debe registrar una ruta tras aceptar una transición de workspace, incluida la apertura inicial exitosa. Las comprobaciones que terminan antes de la aceptación de una transición o quedan obsoletas no registran aperturas. Si falla el historial, la apertura y la persistencia de sesión conservan su resultado. El trabajador puede reintentar un conflicto transitorio sin bloquear GPUI.

A-025 consume `RecentWorkspaceService` en un trabajador. Elimina entradas mediante la ruta exacta recibida, aunque el proyecto ya no exista. Abrir una entrada usa las guardas del selector de workspace y el mismo backend de apertura. Ante ruta inexistente o inaccesible, conservar la sesión activa y ofrecer quitar la entrada. La UI conserva selección y foco al actualizar el listado. El host aprovisiona la ruta privada de estado bajo LOCALAPPDATA.

La activación del puente y la revisión del contrato se coordinan una vez estabilizada A-010-S01. El núcleo y el puente no requieren modificar la bienvenida durante su implementación.
