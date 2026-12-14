# Revisión del delta de A-026-S01

Codex revisó el nuevo manejo de composición de la entrega submitted sobre 5f3c824. Pendiente de corrección antes de integrar. No se reabre la matriz de teclado aprobada ni se da por realizado el IME físico.

En replace_and_mark_text_utf16, al cancelar con cadena vacía sobre una selección no vacía, undo recupera el contenido original pero origin.is_empty() es falso. La llamada posterior replace_range_bytes(origin, "") elimina el texto seleccionado. Además, en el caso de inserción cancelada, History::undo conserva el estado transitorio en redo. Probar seleccionar texto existente con emoji, marcar y cancelar, comprobar texto y selección y verificar que rehacer no resucita la preedición cancelada. Propagar fallos de undo antes de aplicar el rango original.

Antigravity puede usar Resume de A-026-S01 y reenviar solo el delta correctivo. Tras integración y Release, A-030-S01 queda prioritaria.
