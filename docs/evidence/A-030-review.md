# A-030 — Revisión del Submit congelado

Se cotejaron los cinco hashes de la entrega. Se reutilizan las 86 pruebas reportadas por Antigravity con su doble de TerminalService.

Dictamen BLOCKED por pérdida de respuesta bajo contrapresión. C-030 puede omitir TerminalEvent::Snapshot si el receptor está lleno. El contrato pide que el consumidor pueda solicitar otra instantánea. En TerminalManager, tras aceptar snapshot, pending_screen_request_id o pending_history_request impiden pedir otro hasta recibir la respuesta exacta. Si la respuesta se perdió, FrameChanged marca actualización pero deja bloqueada la solicitud pendiente. El visor puede quedar en blanco o mostrar una pantalla antigua incluso cuando se vacía el receptor.

Antigravity puede corregirlo mediante Resume en su reserva actual. Acotar el reintento de pantalla e historial ante la falta de respuesta, evitar solicitudes duplicadas mientras sigue vigente una petición y rechazar respuestas tardías de IDs sustituidos. Añadir un doble determinista que acepte una solicitud y omita la respuesta, entregue un FrameChanged, después responda al reintento y compruebe la recuperación de pantalla e historial. Verificar que el cierre cancela pendientes. Mantener el cableado de ShellLaunchConfig y DesktopTerminal para después de corregir y revisar esta entrega. C-030 sigue en REVIEW a la espera de su dictamen independiente.
