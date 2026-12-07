# A-020 — Auditoría de la entrega congelada

Los siete SHA-256 coinciden con Submit. El binario actual, 19.414.528 bytes, coincide con CCD743E9930DEE9BE108935AE3C44CB25CB88B5878FD3375FE6948D4E8F39CA7. Se ejecutaron las cinco regresiones de sintaxis desde el ejecutable de pruebas existente y aprobaron. No se recompiló ni se reemplazó el release.

El parser está en SyntaxWorker y la espera del ticket se hace fuera de GPUI. La UI comprueba documento, generación, revisión y secuencia antes de tomar capturas. Los TextRun conservan los rangos de texto y el subrayado marcado. Las pruebas cubren colores en los tres temas, Unicode/CRLF, edición incremental, undo/redo, scroll y recarga. Al desactivar, se vacían capturas y tickets y se descartan trabajos en cola. Un análisis ya iniciado puede terminar en segundo plano. El test de cambio rápido cuenta los trabajadores que conserva la UI y no acredita el número de hilos que aún terminan un parseo.

## Bloqueo de coherencia tras saturación

Gravedad media. Reproducción por inspección: mantener el trabajador ocupado con el análisis inicial, llenar la cola con viewports de la revisión actual mediante scroll y editar antes de que drene. En syntax.rs, la última consulta aceptada deja last_sync_ticket vacío. Si el siguiente delta y su snapshot se encuentran con la cola llena, el despacho marca pending_viewport_retry pero no devuelve un Wakeup. Al terminar, los resultados antiguos son rechazados por revisión y gpui_editor.rs solo notifica al aceptar una respuesta o recibir el Wakeup. Si cesa la interacción, la revisión nueva puede quedar con estilo base aunque el trabajador ya esté libre.

- Origen del estado pendiente: [syntax.rs](../../crates/ui/src/syntax.rs#L421).
- Descarte por revisión: [syntax.rs](../../crates/ui/src/syntax.rs#L554).
- Notificación condicionada: [gpui_editor.rs](../../crates/ui/src/gpui_editor.rs#L174).

Corregir la señal de reintento con una notificación acotada que se produzca también cuando una respuesta se descarte o el ticket se cierre mientras existe trabajo pendiente de una generación vigente. Conservar el descarte de resultados y evitar despertar a una pestaña desactivada. Añadir regresión determinista con consumidor pausado, cola llena, edición y recuperación del resaltado sin intervención posterior. Comprobar también que otro cambio de viewport durante la saturación conserve solo la última intención.

## Evidencia pendiente

Completar la comparación de latencia de edición/scroll con y sin resaltado sobre 1, 5 y 10 MiB y la secuencia de cambio rápido en el editor de producción. La evidencia congelada informa tiempo hasta ventana, CPU y memoria con scroll sintético. El tiempo hasta ventana corresponde al arranque.

## Mejora posterior

Evaluar un modo de archivos grandes con fallback explícito a estilo base y límites medibles. En el fixture denso de Rust, el Working Set pasó de 90,78 a 247,44 MiB a 5 MiB y de 107,84 a 419,62 MiB a 10 MiB. Medir también la memoria después de desactivar y, si hace falta, añadir cancelación cooperativa al trabajo en curso. El consumo observado por sí solo no bloquea A-020.

La reserva de Antigravity está vencida y conserva la entrega. Para corregir, hace falta confirmar el cese de la sesión propietaria y regularizarla mediante Recover.

El usuario confirmó el cese de Antigravity. El 7 de diciembre se cotejaron los siete hashes congelados y se ejecutó Recover por el protocolo oficial para corregir exclusivamente la señal de reintento y verificar los criterios pendientes.

Dictamen actualizado. La regresión de saturación y el delta de desconexión tienen evidencia. Las mediciones del candidato enlazado están en A-020.md. Sigue pendiente el cambio rápido de pestañas en escritorio y una medición evento-frame reproducible en un candidato trazable. Se mantiene REVIEW.
