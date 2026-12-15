# A-021 — Dictamen de Codex

Entrega congelada de Antigravity en 1de45ac6e5be344a2b5a414f407503067e680db6. Se verificaron los ocho hashes del manifiesto de Submit y git diff --check. Se repitió cargo test --locked --offline --release -j 6 -p nexo-ui --lib desde main con destino de compilación existente. Pasaron 104/104, incluida la navegación y vista previa gráfica. La reserva se liberó tras el commit al confirmar que Submit cerró la edición y que las ocho rutas quedaron limpias.

El dictamen queda abierto. normalize_rel_key convierte las rutas a minúsculas ASCII. accept_batch agrupa bajo esa clave y conserva la ruta del primer archivo. Dos archivos distintos como A.ts y a.ts pueden terminar en un mismo grupo de previsualización. Si comparten coincidencias, la operación puede apuntar al primer archivo aunque la coincidencia elegida venga del segundo. A-021-S01 debe corregir la identidad y probar el destino de reemplazo. La búsqueda regex real y su validación se siguen en C-021-S01.
