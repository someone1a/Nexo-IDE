# Revisión de integración del 15 de diciembre

## Búsqueda

search_backend.patch tiene SHA-256 14E7E9EEA4BF5A8FAE8D85B9B6A544ED53ADC3D8A6E16E497F28645A98C0EAEF. git apply --stat falla en la línea 18 porque el fragmento no tiene encabezado válido. El parche apunta a src/lib.rs del prototipo y su prueba de integración añadida contiene assert!(true). cargo test --offline --manifest-path C:/tmp/nexo-search-backend/Cargo.toml --no-run falla al resolver C:/tmp/nexo_contracts. La ruta local crates/app/src/desktop.rs está modificada fuera de la reserva de A-021. Su SHA-256 en disco es 9123E2A6F486B1FFC6616A8AEE8F69DE84D6C7A45B91210F86B9B908D399A77B. El borrador declara un campo de backend, inicializa otro y el método del adaptador devuelve None. Se conserva el cambio. La adaptación debe usar los tipos reales de SearchQuery y WorkspaceSearchBackend mediante C-021-S01.

Al conectar el productor regex, la UI actual puede aceptar un rango obtenido del disco sobre un buffer abierto comprobando solo los límites UTF-8. Validar procedencia y revisión antes de reutilizar el rango. Los resultados visibles y los reemplazos deben derivar de la misma instantánea.

## Live Server

El manifiesto aislado de C:/tmp/nexo-live-server tiene SHA-256 5AA1E647DE74F297029A9CAFC47F93923495AF484D6814C42A829910497F7447. La entrada src/lib.rs tiene SHA-256 B1C2A5C1CB5E83BF24F05CAEBA500AA5EBC219102799CE473C5F6EC86FA7A87A y src/bin/integration_test.rs tiene 3C6C48E66B6D9D9DFF97BF7FF306B9A605A1F90A0EB5C34AD28A36E15889E002. Se inspeccionaron también los módulos de nivel raíz. cargo test --offline --manifest-path C:/tmp/nexo-live-server/Cargo.toml --no-run falla por la misma ruta a nexo-contracts. Añade Tokio full y dependencias sin lockfile propio. La entrada activa simula el detector devolviendo true, usa UnboundedSender bajo std::sync::mpsc y define un servidor HTTP que imprime el arranque. El ensayo ejecutable no acredita un flujo watcher→SSE sobre el servidor del IDE. La integración debe ampliar el LiveServer loopback ya presente en C-034 cuando C-022 se apruebe.

## Revisiones de tareas Codex

- C-022, d80b999. Se contrastaron los límites e identidad del índice y pasaron los seis tests explorer::index de nexo-workspace desde main. El primer intento dentro del sandbox denegó hard links y junctions. El reintento autorizado pasó 6/6. Pendiente dictamen externo sobre el delta de C-022.
- C-032-S04, b6f819c. Se confrontó el alcance del adaptador con la ficha y la evidencia, y pasaron 4/4 pruebas editor::tests de nexo-lsp desde main. Pendiente dictamen externo sobre conversiones, vigencia y consumo de resultados. El flujo TypeScript con servidor real se conserva en la evidencia original.
- C-033-S03, c3956ac. La prueba gráfica incluida pasó en la suite 104/104 de nexo-ui. El registro 78dd806 incorporó la descripción de la corrección y evidencia de otras tareas. No contiene un dictamen de revisión sobre c3956ac. Quedan pendientes ese dictamen y confirmar el nuevo candidato con teclado físico.

## Entregas y coordinación

A-027-S01, A-024 y A-025 están READY. Revisamos reservas, archivos y referencias locales. No apareció una entrega de Emmet, de interfaz de Formatter ni de proyectos recientes para integrar. C-024-S01 ya está DONE. El puente de recientes 5888601 sigue en REVIEW con C-025-S01.

OpenCode puede aportar un parche y evidencia desde un directorio aislado. El protocolo actual valida únicamente Codex y Antigravity, exige propietario reconocido en la ficha y concentra Grant, Recover y Commit en Codex. Para admitir un tercer propietario se requiere acordar rutas y responsabilidades y probar colisiones, expiración, rotación, congelación y el rechazo de escrituras Git fuera de Codex. La incorporación formal queda como decisión de coordinación. Un parche del autor tampoco satisface una revisión independiente de ese mismo parche.

C-023 sigue detrás de A-022. A-022 espera cerrar A-021 y C-022. Los gates de Developer Preview siguen vigentes.

## Continuación desde 2bac4d5

Los prototipos de Qwen quedan descartados como candidatos. Se conservaron los archivos originales y se volvieron a comprobar las huellas del parche de búsqueda y de la entrada de Live Server. C-021-S01 y C-034-S01 reutilizarán los backends del repositorio.

Walter autorizó preservar el borrador de desktop.rs y restaurar solo la ruta. Se verificaron HEAD, índice, ausencia de reservas activas y la huella observada del borrador antes de operar. El respaldo local quedó en .nexo/desktop-draft-9123e2a6/desktop.rs con SHA-256 9123E2A6F486B1FFC6616A8AEE8F69DE84D6C7A45B91210F86B9B908D399A77B. La restauración acotada dejó la ruta igual a HEAD. Los archivos auxiliares preexistentes se conservaron. C-021-S01 queda en TODO por A-021-S01.
