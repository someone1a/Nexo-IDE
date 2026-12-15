# A-030 — Revisión del Submit congelado

Se cotejaron los cinco hashes de la entrega. Se reutilizan las 86 pruebas reportadas por Antigravity con su doble de TerminalService.

Dictamen BLOCKED por pérdida de respuesta bajo contrapresión. C-030 puede omitir TerminalEvent::Snapshot si el receptor está lleno. El contrato pide que el consumidor pueda solicitar otra instantánea. En TerminalManager, tras aceptar snapshot, pending_screen_request_id o pending_history_request impiden pedir otro hasta recibir la respuesta exacta. Si la respuesta se perdió, FrameChanged marca actualización pero deja bloqueada la solicitud pendiente. El visor puede quedar en blanco o mostrar una pantalla antigua incluso cuando se vacía el receptor.

Antigravity puede corregirlo mediante Resume en su reserva actual. Acotar el reintento de pantalla e historial ante la falta de respuesta, evitar solicitudes duplicadas mientras sigue vigente una petición y rechazar respuestas tardías de IDs sustituidos. Añadir un doble determinista que acepte una solicitud y omita la respuesta, entregue un FrameChanged, después responda al reintento y compruebe la recuperación de pantalla e historial. Verificar que el cierre cancela pendientes. Mantener el cableado de ShellLaunchConfig y DesktopTerminal para después de corregir y revisar esta entrega. C-030 sigue en REVIEW a la espera de su dictamen independiente.

## Segunda revisión del delta de saturación

5 de 5 hashes de Submit coinciden. Se reutilizan las 88 pruebas, formato y Clippy reportados. PendingSnapshot separa pantalla e historial, descarta IDs sustituidos y cancela pendientes al cerrar. El timeout y el backoff recuperan pérdidas transitorias. Se mantiene BLOCKED por las siguientes rutas del delta.

1. Al vencer el último intento, expire_pending_requests borra needs_screen_refresh o activa history_retries_exhausted. QueueFull termina en los mismos estados. Desaparecer la contrapresión no cambia esas banderas. Si la última FrameChanged ya se consumió y el proceso queda en reposo, no se volverá a pedir pantalla. Para historial, FrameChanged tampoco desbloquea los intentos agotados. El caso dirigido existente afirma el máximo de solicitudes y cierra la sesión inmediatamente después, por lo que no verifica la recuperación posterior. Mantener las seis solicitudes de la ráfaga y luego programar un sondeo espaciado, o usar una señal de capacidad explícita, con una prueba que restablezca la respuesta sin generar entrada ni otra revisión.

2. Exited rearma la pantalla solo si todavía no hay pantalla o si se conoce una revisión posterior. Si ya se mostraba una pantalla y se perdió el aviso de la última revisión, puede terminar el bombeo sin pedir la instantánea final. Solicitar un último snapshot de pantalla al entrar en Exited, aun cuando el último aviso de frame se haya perdido. Simular pantalla previa, salida final y StateChanged entregado o recuperado por state, sin FrameChanged para esa última revisión.

3. En Exited, needs_event_pump tiene en cuenta solicitudes pendientes y needs_screen_refresh, pero omite una espera de historial tras QueueFull en next_history_attempt_at. Sin otra solicitud activa, el bombeo se detiene antes del plazo de reintento. Verificar historial visible tras Exited, un QueueFull transitorio y recuperación sin otra interacción. El bombeo debe terminar cuando pantalla final e historial solicitado estén resueltos, o cuando se cierre la vista o sesión.

No se tocó la entrega congelada. Los casos se determinaron por inspección dirigida del delta y del contrato de pérdida de notificaciones. El backend C-030 conserva el gate de dictamen independiente. El cableado de C-033 y su candidato quedan pendientes.

## Revisión de SnapshotSlot

Manifiesto de la entrega analizada, con cinco archivos cotejados antes y después del regreso a main. SHA-256 4E82545CA16392F609718FF882AFC40D8E67D872099636AA08B15F94A08F318D. Se conserva la evidencia de 89 pruebas, formato y Clippy. Los tres hallazgos anteriores se consideran resueltos en el alcance de su revisión. El dictamen sigue BLOCKED por el caso nuevo de actividad residual.

Si una pestaña Exited tenía historial pendiente al perder el foco, su slot puede terminar en Scheduled. El gestor solo atiende solicitudes de historial de la pestaña activa, pero next_poll_delay sigue leyendo el slot inactivo. Una vez vencido el plazo, el bombeo puede despertar en intervalos mínimos indefinidamente. Antigravity puede reanudar la entrega dentro de su reserva. El delta debe neutralizar la espera que deja de ser atendible al cambiar de pestaña y reactivar la solicitud al volver si todavía falta historial. Cubrir el cambio de pestaña con una sesión Exited, el rechazo de su respuesta tardía y el fin del bombeo sin trabajo atendible.

Verificar además que los reintentos lentos con un trabajador congestionado no desplacen entrada interactiva ni llenen la cola con solicitudes sustituidas. El backend acota la cola a 16 comandos, mientras que el timeout de la UI deja viva una petición ya encolada. Concentrar la siguiente revisión en ese caso y la actividad residual, sin repetir los tres casos aprobados. C-030 conserva su dictamen independiente como prioridad y C-033 mantiene el cableado de producción pendiente.

## Delta de congestión y pestañas sobre 4353032

Codex revisó la entrega submitted. cargo test --locked -p nexo-ui --lib terminal:: pasó 13 casos. Aceptados suspensión, reactivación, cierre y despertar rápido. Pendiente únicamente recuperación con respuestas perdidas. En service.rs el canal compartido de ocho eventos admite descartes por try_send. Si se pierden ocho Snapshot acumulados, unacked_enqueued_snapshots nunca baja de ocho aunque el trabajador ya esté libre. El doble de congestión entrega respuestas antiguas y oculta este caso. Probar pérdida total seguida de disponibilidad sin respuesta antigua, con recuperación de pantalla e historial y entrada disponible bajo atasco. Coordinar renovación de credencial antes de Resume.

## Recuperación del 14 de diciembre de 2026

Walter confirmó el cese de la sesión anterior y Antigravity verificó la ausencia de procesos asociados. Codex ejecutó Recover con ConfirmedStopped por vencimiento de credencial y comprobó antes y después los cinco SHA-256 de Submit. Se preservaron crates/ui/src/lib.rs, crates/ui/src/terminal.rs, crates/ui/src/gpui_terminal.rs, docs/evidence/A-030.md y docs/tasks/A-030.md.

Antigravity puede recuperar la credencial en %LOCALAPPDATA%\Nexo IDE\Coordination\A-030.token.dpapi con ConvertTo-SecureString bajo el mismo usuario de Windows. Mantenerla en variable privada sin imprimirla. Usar Resume antes de editar, corregir la pérdida de capturas y volver a Submit. Vigencia inicial hasta 2026-12-15 06:41 UTC. Comprobar List antes de reanudar.

## Submit 2abcd2b32b322b96e81c61eb4340c93bfaa9e4d8

Codex aprueba el delta de recuperación de ocho respuestas perdidas en A-030. El sondeo espaciado no exige respuestas anteriores y la confirmación acumulativa recupera pantalla e historial. Pasaron los dos casos filtrados por loses_eight_snapshot_replies y congested_bounded_worker con cargo test --locked --offline -p nexo-ui --lib. Commit comprobó las cinco rutas congeladas. Antigravity puede ejecutar Release.

El intervalo máximo de 32 segundos no asegura por sí solo capacidad libre si el trabajador deja de consumir indefinidamente. C-030-S02 protege la entrada en la cola real. C-033 conserva sus dependencias y validación de producción.

## A-030-S01 — Dictamen del delta de renderizado

Codex cotejó los tres SHA-256 de Submit y aprobó el delta de 47bad2e52ff64b5dd45267c0e5c884dd450fcaa7. El contenedor usa flex en columna, el canvas ocupa el espacio disponible y prepaint evita dibujar una barra sin área suficiente y limita el mínimo a la altura real. Antigravity reportó 96 pruebas. Su regresión usa ventana GPUI y un doble del servicio. La comprobación de ConPTY real sigue en C-033-S02. Release habilitado para el propietario.
