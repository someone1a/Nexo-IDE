# Mutaciones del explorador

El servicio público aditivo vive en `nexo_contracts::explorer`. `DesktopWorkspace` lo implementa con el mismo servicio de archivos que usa Guardar. El núcleo conserva su independencia de GPUI. La conexión con el shell nativo se coordina con Antigravity bajo A-022-S01.

## Solicitudes y respuestas

| Interfaz | Semántica |
| --- | --- |
| `inspect_explorer_target(workspace, path)` | Obtiene tipo e identidad de la entrada visible. Usar antes de un diálogo de renombrado o confirmación de eliminación. Conservar el `ExplorerTarget` sin modificarlo. |
| `mutate_explorer(workspace, ExplorerMutation::Create { parent, name, kind })` | Crea un archivo vacío o una carpeta. Un padre vacío representa la raíz autorizada. Devuelve `Created { path, kind }`. |
| `ExplorerMutation::Rename { target, name }` | Renombra en el mismo directorio, incluidos cambios solo de mayúsculas en Windows. Devuelve `Renamed { from, to, kind }`. En carpetas, el prefijo anterior cambia para todos los descendientes. |
| `ExplorerMutation::Remove { target }` | Quita una entrada del árbol activo y la conserva en una ruta local de recuperación. Devuelve `Removed { path, recovery, kind }`. Una carpeta no vacía se conserva como un único subárbol. |
| `ExplorerMutationResult { workspace, change }` | Devuelve las rutas relativas confirmadas por el backend. La UI debe cotejar el workspace, la época y el identificador de su solicitud antes de aplicarlo. |

Todos los métodos son síncronos y se invocan desde un trabajador. Los argumentos son rutas relativas y un único nombre UTF-8 por operación. El servicio valida nombres reservados de Windows y rechaza rutas absolutas, escapes, aliases cortos, reparse points y las rutas de recuperación. El destino se crea o renombra sin reemplazar entradas existentes. El backend verifica el tipo, la identidad y la versión local de un origen preparado antes de operar sobre él. La identidad del workspace cambia al reabrir incluso la misma raíz.

Los resultados de error diferencian nombre inválido, ruta protegida, salida del workspace, colisión, conflicto de origen, workspace equivocado, permisos, archivo ocupado y E/S. `Conflict` requiere recargar y volver a preparar el origen. La UI conserva el búfer y revalida estado ante errores. La creación y el renombrado publicados son operaciones únicas en disco. Las respuestas no se usan para rehacer operaciones de manera automática.

## Confirmación, documentos abiertos y actualización

- Ejecutar el flujo de creación desde el menú existente y desde Nuevo archivo y Nueva carpeta. Si no existe raíz activa, usar primero el selector nativo de carpeta. Confirmada la creación de un archivo, refrescar árbol y Quick Open y abrir el archivo desde el resultado.
- Para renombrar o quitar, antes de despachar comprobar documentos afectados por ruta exacta o prefijo de componentes, sin confundir nombres de carpeta con prefijos de cadenas. La comparación de rutas de Windows debe respetar la identidad del documento y el casing registrado. Bloquear o resolver explícitamente modificaciones pendientes y esperar guardados, aperturas y recargas incompatibles. Mantener la exclusión sobre la entrada y sus descendientes hasta obtener el resultado. El mutex del servicio secuencia las escrituras físicas y la UI evita que un guardado anterior se despache sobre un nombre reutilizado.
- En un renombrado confirmado, actualizar las rutas de los documentos abiertos y restaurados, incluidas las rutas bajo carpetas, sin perder su búfer, historial o selección. No dejar una copia duplicada de la pestaña por un cambio de mayúsculas. Actualizar árbol, Quick Open y sesión desde las rutas retornadas.
- Para quitar, requerir confirmación explícita con ruta y alcance, incluyendo el subárbol completo si se trata de una carpeta. Mostrar que el contenido queda en recuperación local, y comunicar la ruta exacta en caso de éxito. Cerrar o reconciliar únicamente las pestañas afectadas y resueltas, refrescar árbol y Quick Open y persistir la sesión. Un error no autoriza cierre, descarte ni una operación destructiva alternativa.
- Ante cambio de workspace o resultado obsoleto, ignorar el resultado para la UI actual. Si se reabre la raíz, volver a enumerar desde disco. C-022 mantiene la detección de modificaciones externas por watcher.

## Eliminación recuperable

El proveedor de escritorio mueve la entrada al mismo directorio bajo un nombre reservado `.nexo-save-removed-*`, mediante un renombrado sin reemplazo. No recorre ni sigue enlaces dentro de la carpeta quitada. El árbol y Quick Open excluyen esta recuperación. El resultado entrega la ruta para recuperación manual en el sistema de archivos. La papelera del sistema queda pendiente hasta disponer de un mecanismo que preserve identidad y confinamiento de forma equivalente. Una indisponibilidad o fallo jamás autoriza borrado permanente.

## Integración con A-022-S01

Para conectar la UI sin acoplarla a `nexo-app`, Antigravity puede añadir a `WorkspaceBackend` un acceso optativo a `&dyn ExplorerMutations` con valor predeterminado `None`. Así el shell de demostración y backends existentes siguen compilando. Codex conectará el acceso devolviendo `Some(self)` en `DesktopWorkspace` cuando ese método esté disponible. Coordinar la forma definitiva en la revisión del consumidor antes de modificar el contrato existente. Los menús y botones consultan disponibilidad del servicio. A-022-S01 valida la conexión con un release real, incluido el flujo para crear el contenido de un proyecto desde una raíz nueva.
