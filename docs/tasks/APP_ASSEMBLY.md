# Contrato propuesto de ensamblaje de escritorio

Preparación para A-013 y C-014. El punto de entrada de producción pertenece a crates/app. Se confirma el contrato entre Codex y Antigravity antes de editar manifiestos o interfaces compartidas.

| Componente | Responsabilidad |
| --- | --- |
| nexo-app | Obtener la raíz autorizada y la ruta del estado local. Crear WorkspaceFiles, adaptar el backend que recibe el shell y coordinar restauración y persistencia. Ejecutar E/S fuera del hilo gráfico. |
| nexo-ui | Mantener pestañas, foco, selección, revisión visible, avisos y consentimiento de descarte. Recibir el backend y estado inicial por inyección. El backend en memoria queda disponible para demostración y pruebas. |
| nexo-editor-core | Mantener texto y revisiones con EditHistory. Conservar el búfer, selección e historial mientras se ejecuta la E/S. |
| nexo-workspace | Validar rutas, enumerar, leer, comprobar la versión observada y publicar sin reemplazar un destino concurrente. Devolver el error y la ruta de recuperación disponible. |
| nexo-settings | Cargar y persistir preferencias y metadatos de sesión. Restablecer valores por defecto con diagnóstico si los datos son ilegibles. |

## Operaciones y resultados

- Enumeración y lectura usan rutas relativas al workspace autorizado. Las respuestas incluyen la identidad de la solicitud y del workspace. La UI descarta resultados de un workspace anterior o de una vista que dejó de existir.
- Guardar captura la identidad de la pestaña y del documento, la revisión, la línea base de disco y el texto exacto enviado. El adaptador abre por WorkspaceFiles, compara el texto observado con la línea base y usa el mismo OpenedFile para guardar. Serializar guardados por documento y rechazar respuestas fuera de orden. El resultado exitoso identifica el contenido publicado y la recuperación del contenido anterior. El error entrega su causa y la recuperación cuando existe.
- Al confirmar un guardado, actualizar la línea base de disco al contenido publicado. Un resultado obsoleto no cambia el búfer ni la selección. La limpieza del estado dirty y el cierre se permiten solo si ya no quedan cambios posteriores pendientes. Los errores conservan texto, historial y estado dirty. Mantener visible la recuperación hasta que el usuario pueda consultarla.
- Recargar captura identidad y revisión después de una confirmación de descarte cuando se necesita. Si el búfer cambió mientras se leía, conservarlo y volver a ofrecer una decisión. La recuperación se abre en solo lectura, incluidos pegado, teclado e IME.
- Restaurar pestañas con la raíz activa y las rutas relativas de la sesión. Mantener orden y foco, omitir archivos inaccesibles con diagnóstico y conservar los límites de carga de C-013. Persistir metadatos de la sesión por separado del contenido de documentos.

## Verificación de producción

Probar el binario de crates/app con una carpeta temporal real. Abrir y editar, guardar y cotejar bytes desde un segundo lector, preservar una modificación externa, exponer la ruta de recuperación y restaurar las pestañas al reiniciar. Añadir pruebas deterministas con guardado y recarga diferidos, edición posterior y respuestas fuera de orden. Usar los artefactos MSVC existentes y limitar el alcance de compilación durante la corrección.
