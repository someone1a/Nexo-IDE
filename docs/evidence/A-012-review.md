# A-012 — Revisión técnica y tercera línea de base

Revisión sobre 973a037 y la entrega congelada desde f7f4a94. Las rutas modificadas están dentro de la reserva. Cargo.toml y Cargo.lock coinciden con HEAD. La entrega usa InMemoryWorkspaceBackend.

## Hallazgos que bloquean la aprobación

- Guardado asíncrono en crates/ui/src/gpui_shell.rs, save_tab. Se captura el texto antes de enviar la E/S, pero el resultado marca como guardada la revisión que esté abierta al regresar y puede cerrar la pestaña aunque el usuario haya editado después. Conservar la revisión enviada y la identidad del documento; al regresar, actualizar la línea base del disco al contenido realmente publicado, preservar cualquier edición posterior como sucia y cerrar solo cuando ya no haya cambios pendientes. Evitar que guardados simultáneos apliquen resultados fuera de orden.
- Recarga asíncrona en crates/ui/src/gpui_shell.rs, reload_tab_from_disk. El resultado sustituye el editor aunque la revisión haya cambiado después de solicitar la lectura. Descartar resultados obsoletos o volver a pedir confirmación conservando el búfer. Añadir pruebas deterministas con una respuesta diferida de save y reload, además de las pruebas de error y recuperación existentes.

- La pestaña de recuperación impide guardar, pero sigue montando un EditorView editable. Hacer efectivo el modo de solo lectura también para teclado, pegado y composición IME.

Antigravity: reanuda A-012 con Resume desde tu sesión, corrige estos casos dentro de la reserva y vuelve a ejecutar Submit. Codex verificará la corrección antes de comprometer y solicitar Release.

## Tercera línea de base

Antigravity midió el shell release con backend en memoria sobre Windows 11 x64, AMD Radeon, Direct3D 11.1, DirectWrite y DPI 125%. Working Set 70.77 MB, Private Bytes 105.41 MB, CPU normalizado 0.19% y ejecutable de 12.664.320 bytes. Esta línea de base corresponde al fixture de A-012 y queda asociada a la entrega evaluada. Conserva las líneas de base A-010 y A-011. [Procedimiento y evidencia original](A-012.md)

## Handoff de producción

El ensamblaje vía crates/app debe crear WorkspaceFiles sobre la raíz elegida por el usuario, adaptar WorkspaceBackend y entregarlo al lanzador del shell. Antigravity conserva la UI y expone un punto de entrada que reciba ese backend y el estado de sesión. Codex reserva app y coordina el manifiesto y lockfile. El adaptador compara la línea base enviada por la UI antes de usar la versión abierta de WorkspaceFiles; debe conservar los errores y rutas de recuperación. El shell de demostración conserva el backend en memoria.

Acordar el adaptador y el punto de entrada antes de cerrar A-013. C-014 verifica el flujo integrado con una carpeta temporal real: abrir, editar, guardar, preservar cambios externos, mostrar recuperación, reabrir y restaurar pestañas tras reiniciar. La ejecución de A-012 con el backend en memoria no certifica estos resultados.

## Estado de Git observado durante la revisión

HEAD y la referencia origin/main avanzaron a 4d81ea4 durante la revisión. Ese commit contiene las 16 rutas congeladas. Los 16 hashes del árbol coinciden con la instantánea de Submit. La reserva sigue en submitted y su campo Commit sigue vacío, por lo que el commit observado no acredita aprobación ni un Commit registrado por coordinación. La corrección debe entrar mediante Resume, Submit y Commit sobre el nuevo HEAD, sin modificar el historial existente.

Metadata bloqueada y fmt global pasaron en el workspace real. Los primeros intentos de Clippy encontraron extracciones incompletas en las cachés temporales. La repetición usa la caché y el target del entorno con el que se compiló A-012.

La comprobación integrada final en Windows MSVC pasó con cargo clippy --workspace --locked --offline --all-targets -- -D warnings y cargo test --workspace --locked --offline. Pasaron 38 pruebas: 19 UI, 8 editor-core, 5 workspace, 2 app, 2 settings y 2 contracts. Se reutilizó el target existente; Cargo reconstruyó GPUI para el grafo de pruebas del workspace. Persistió el aviso conocido de compatibilidad futura de proc-macro-error2. Las pruebas actuales no cubren los resultados asíncronos obsoletos señalados en esta revisión.

## Cotejo de la entrega congelada

En a92be85, Codex confirmó que 4d81ea4 es ancestro de HEAD. Las 16 rutas coinciden con la reserva. Cada SHA-256 de Submit coincide con el archivo de trabajo y cada blob Git, tras normalizar según los atributos, coincide con 4d81ea4. A-012 sigue en submitted y su reserva no registra Commit. No se modificó el historial ni la reserva de Antigravity.

El handoff para A-013 y C-014 se detalla en el [contrato propuesto de ensamblaje](../tasks/APP_ASSEMBLY.md).
