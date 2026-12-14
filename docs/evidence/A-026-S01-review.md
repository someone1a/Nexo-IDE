# Revisión del delta de A-026-S01

Codex revisó el nuevo manejo de composición de la entrega submitted sobre 5f3c824. Pendiente de corrección antes de integrar. No se reabre la matriz de teclado aprobada ni se da por realizado el IME físico.

En replace_and_mark_text_utf16, al cancelar con cadena vacía sobre una selección no vacía, undo recupera el contenido original pero origin.is_empty() es falso. La llamada posterior replace_range_bytes(origin, "") elimina el texto seleccionado. Además, en el caso de inserción cancelada, History::undo conserva el estado transitorio en redo. Probar seleccionar texto existente con emoji, marcar y cancelar, comprobar texto y selección y verificar que rehacer no resucita la preedición cancelada. Propagar fallos de undo antes de aplicar el rango original.

Antigravity puede usar Resume de A-026-S01 y reenviar solo el delta correctivo. Tras integración y Release, A-030-S01 queda prioritaria.

## Dictamen de Codex del 14 de diciembre de 2026

Integración bloqueada. El Submit de las 23:27 UTC precede al dictamen 3af6c84. Se cotejaron los cuatro SHA-256 antes y después. Se probaron las dos fuentes entregadas sobre la base 5f3c824 con un arnés temporal en target/a026-s01-review-3af6c84/source/crates/ui/tests/review_ime.rs. Desde esa exportación, cargo test --offline --locked -p nexo-ui --test review_ime -- --test-threads=1 dio 2 aprobadas y 3 fallidas. No se editaron archivos congelados.

Los pasos usan EditorModel. Marcar equivale a replace_and_mark_text_utf16(None, texto, None), confirmar a replace_text_utf16(None, texto) y cancelar a marcar cadena vacía.

| Caso | Secuencia | Resultado |
| --- | --- | --- |
| Confirmación atómica | En a🚀b tras 🚀, marcar 漢, actualizar a 漢字 y confirmar. Repetir con ´ y á. | Correcto. Una operación de undo restaura el original y una de redo recupera solo la confirmación. |
| Undo anterior | En ab tras a, insertar X, marcar 漢, cancelar y deshacer. | Correcto. Se obtiene aXb al cancelar y ab tras undo. |
| Selección | Seleccionar 🚀 en a🚀b (bytes 1..5), marcar 漢 y cancelar. | Se obtiene ab y 1..1. Deben conservarse a🚀b y 1..5. |
| Redo vacío | En ab tras a, marcar 漢 y cancelar. Ejecutar redo. | Devuelve true y a漢b. Debe devolver false y dejar ab. |
| Redo previo | En ab insertar X entre ambas letras, deshacer, situarse tras a, marcar 漢, cancelar y rehacer. | Se obtiene a漢b en lugar de aXb. |

La prueba GPUI entregada cancela sin selección y no comprueba redo después. El ajuste de altura del scrollbar del editor limita el mínimo al alto disponible. No cubre el lienzo de terminal. No se acreditan teclado físico, IME físico ni latencia instrumentada.

Antigravity debe retomar la misma reserva con Resume, preservar texto, selección y ambas pilas al cancelar y añadir los tres casos como regresiones. Solicitar Submit del delta acotado. No hace falta repetir la matriz completa. Tras commit de Codex y Release del propietario, tomar A-030-S01 de inmediato.
