# Port de las entregas gráficas aisladas

Las siete copias están en C:/Users/carra/.gemini/antigravity/brain/646d20af-1374-42be-8ad8-d462b846f876/scratch. Son árboles exportados sin metadatos Git. Los recuentos reportados se refieren a las copias. La aceptación requiere validar los deltas sobre main.

1. A-024 Formatter. READY para Antigravity. Portar formatter_ui.rs y las acciones del shell usando FormatterService y las guardas existentes de guardado y cambio de workspace. El parche UTF-16 a024_shell.patch se pudo leer al convertirlo a UTF-8, pero sus hunks no coinciden con main. Conservar el overlay de búsqueda, el watcher y las aprobaciones de Format on Save.
2. A-027 Emmet. El motor ya está confirmado. Delta aislado en target/antigravity-a027-port/A-027.patch con SHA-256 9D6491A62A322E595BE67526612D4BFF9AC690830B1832974E0DD3A30BC699F1. git apply --check pasó sobre main. Se aplicó el delta en una exportación aislada de a8ec81d y pasaron 115/115 pruebas con cargo test --locked --offline --release -j 6 -p nexo-ui --lib. Toca editor.rs, gpui_editor.rs y lib.rs. La ruta del shell no es necesaria para este delta. Con A-027-S01 liberada y DONE, A-027 puede reservarlas.
3. A-028 Path IntelliSense. Adaptar extracción y menú de path_completion_ui.rs a WorkspaceBackend::complete_path. La resolución se queda en C-028. A-028 requiere cerrar el watcher y el puente de escritorio.
4. A-032 LSP. Portar estados y presentación desde lsp_ui.rs y adaptar la composición al trabajador aprobado de C-032-S06. La copia de desktop.rs difiere de main. Las revisiones de C-032-S04 y C-032-S05, C-023 y C-032 siguen pendientes.
5. A-025 Recientes. READY para Antigravity. Portar recent_ui.rs y el delta del shell. El parche UTF-16 a025.patch decodificado requiere adaptación. La aceptación sigue sujeta a C-025-S01.
6. A-034 Live Server. La copia expone live_server_ui.rs. Conectar al servidor real después de C-034 y preservar el prefijo loopback y el control explícito.
7. A-031 Git. La copia expone git_ui.rs y consume el contrato. C-031 y A-030 siguen siendo los gates para incorporar la interfaz.

A-024 y A-025 comparten gpui_shell.rs. Portar una entrega a la vez en esa ruta y verificar su delta sobre el HEAD resultante. A-024 ya reservó editor.rs y lib.rs. A-027 espera el Release de A-024 en esas rutas y vuelve a validar el delta sobre el resultado. El hunk de lib.rs requiere reconciliar el nuevo registro de Formatter. Conservar el candidato anterior hasta disponer de un conjunto integrado y validado.

## Reanudación del 16 de diciembre

A-024 ya estaba en cbe075b y se liberó tras cotejar los siete hashes congelados. C-024-S02 corrigió el guardado y dejó gpui_shell.rs libre. A-025 sometió una lista de rutas concatenadas y congeló solo la ficha. Se preservó su código en target/a025-manifest-recovery con hashes y un delta A-025.patch. Se cotejó su aplicación con git apply --cached --check. Reentregar usando el arreglo PowerShell -Paths @('ruta1','ruta2') y verificar cada ruta por separado antes de escribir o entregar. La ficha permanece en su reserva original. El gate de C-025-S01 sigue vigente.

El delta de A-027 se ajustó por fusión de tres vías tras Formatter y quedó en target/antigravity-a027-after-formatter/A-027.patch. Aplica al índice de 37e9a47. Conserva el registro del módulo Formatter. Revalidar tras integrar A-025 porque ambos cambios registran módulos en lib.rs.

## Reentrega de A-025

El nuevo manifiesto contiene los cinco archivos esperados. Codex cotejó sus hashes y verificó que el parche preservado se puede invertir limpiamente sobre la entrega. Commit e20284e86339bceebef230177e5b525e5f8fb3a4. La evidencia congelada de Antigravity conserva las 116 pruebas y Clippy. A-025 sigue en REVIEW por C-025-S01 y la reserva está disponible para Release. La ficha de hash se actualizará tras liberar sus rutas.

El delta de A-027 se fusionó sin conflictos sobre ese commit, en target/antigravity-a027-after-recents/A-027.patch. SHA-256 A29016F54D140F5732C7A347A73F2E7245A0462DCD73A15054F35F1468005210. git apply --cached --check aprobó. Mantiene ambos registros, Formatter y Recientes, y solo toca editor.rs, gpui_editor.rs y lib.rs. A-027 sigue READY.
