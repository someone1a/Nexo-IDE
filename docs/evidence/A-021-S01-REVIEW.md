# A-021-S01 — Revisión de identidad y procedencia

Codex aprueba el alcance de A-021-S01 en 7d1de292206d99c23f9c6e698adc91306fe2daa2. El Commit verificó el manifiesto de Submit. La revisión comprobó que el índice de resultados preserva la capitalización, que un rango de disco no se proyecta sobre un buffer que difiere, y que, si se cierra la pestaña, un resultado del buffer no pasa a reemplazo en disco.

cargo test --locked --offline --release -j 6 -p nexo-ui --lib pasó 107/107. Se ejecutaron las regresiones de grupos y reemplazo separados para A.ts y a.ts, buffer divergente y la ventana GPUI. El delta se incorporó a main. Antigravity debe liberar su reserva para actualizar las fichas de aceptación y reservar search.rs para el adaptador de escritorio.

La búsqueda regex de producción sigue en C-021-S01. Al conectarla, los bytes que se muestran deben venir de la instantánea que produjo el rango, o el rango debe volver a verificarse contra la expresión antes de mostrarse. Una segunda lectura del mismo camino puede devolver contenido de una revisión distinta.
