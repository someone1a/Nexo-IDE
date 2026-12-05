# Incidente de coordinación 001

## Preservación

El reflog sitúa df16f3c inmediatamente antes de 532b403 y b527d73. df16f3c es el último estado administrativo válido identificado. Conservaba A-012 en REVIEW y A-013 en TODO. Su registro de revisión documentó que la instantánea de A-012 solo cubría cuatro cambios y que editor.rs y gpui_editor.rs se habían editado fuera de la reserva.

Al iniciar la recuperación, HEAD era b527d73 y el árbol y el índice estaban limpios. No había archivos no ignorados sin seguimiento. Los cambios locales mencionados en el aviso no estaban presentes como diffs al inspeccionar. El registro ignorado contenía cero reservas y autorizaciones. No se presume que la copia actual refleje un estado local anterior que ya no esté disponible.

Bajo el bloqueo exclusivo de coordinación se copiaron reservations.json, coordination.lock, el índice binario de Git, estado, reflog y diffs binarios staged y unstaged. Ambos diffs estaban vacíos. Se creó refs/recovery/coordination-incident-001 sobre b527d73 y se verificó un bundle con historial completo. Los archivos y su manifiesto de SHA-256 se conservan localmente en .nexo/incident-001-5a991048. No se movió main hacia atrás ni se borraron archivos.

## Auditoría

532b403 contiene seis rutas. Cuatro son código de UI (editor.rs, gpui_editor.rs, gpui_shell.rs y tabs.rs). Dos son ficha y evidencia. La cabecera Nexo-Reservation del commit no prueba la integridad de la reserva tras las modificaciones manuales reportadas. Se conservó todo su contenido y se distingue código candidato de aprobación administrativa.

El código tiene cambios compatibles con lo anunciado por Antigravity: protección de solo lectura e IME en editor.rs y gpui_editor.rs, comprobaciones de identidad y secuencia en la UI y regresiones de guardado y recarga. tabs.rs incorpora correcciones posteriores al hallazgo de df16f3c: begin_save y begin_reload se excluyen mutuamente y las respuestas validan una generación del modelo que cambia al recargar. El código y las pruebas de generación y operaciones cruzadas se conservan. Sin una instantánea auténtica completa, Git no permite atribuir por línea las diferencias entre Antigravity y TRAE. Los hashes preservados son del contenido observado, no del Submit original perdido.

b527d73 cambió A-012 a DONE en ficha e índice y A-013 a READY solo en el índice. La ficha de A-013 seguía TODO. El cierre administrativo se corrige sin revertir código. No se registró una aprobación para 532b403.

## Coordinación y recuperación controlada

List y la reserva ADMIN funcionan sobre el registro actual. Recover requiere una entrada existente y no puede recuperar una reserva borrada del registro. No se reconstruyó ninguna reserva activa ni se reutilizaron identificadores, tokens o snapshots. TRAE queda excluido de escrituras e integración por decisión del usuario.

Antes de autorizar correcciones, Codex y Antigravity deben identificar la sesión y las rutas originales, comprobar que no queden procesos de escritura sobre ellas y cotejar la copia preservada con los archivos actuales. Si aparece un registro auténtico, conservarlo como evidencia y comparar su instantánea bajo el bloqueo exclusivo. Cualquier mecanismo para importarlo debe validar versión, propietario, rutas, conflicto, estado Git y hashes, registrar la auditoría y reemitir credenciales solo tras confirmar el cese de los procesos. No reemplazar reservations.json a mano.

Sin un registro auténtico, usar la vía oficial: mantener A-012 en REVIEW mientras se cotejan cambios y pruebas. Si requiere más edición, tras coordinar la sesión y verificar rutas limpias, Codex puede reabrir formalmente la ficha mediante ADMIN y Antigravity adquirir una reserva nueva con rutas exactas mediante Reserve. La siguiente entrega debe incluir las rutas de editor y shell y evidencia para las regresiones de guardado, recarga, reapertura, generaciones y solo lectura. Antes de cualquier cierre se requiere revisión de Codex sobre el commit exacto y la liberación de la reserva. A-013 permanece en TODO.

## Validación de la recuperación

Codex verificó los SHA-256 del respaldo y la referencia del bundle. El código de UI de HEAD y del árbol de trabajo coincide con 532b403. Pasaron cargo fmt --all -- --check y cargo test --locked --offline -p nexo-ui --lib en Windows MSVC. Pasaron 28 pruebas de UI, incluidas la exclusión bidireccional entre guardado y recarga, las revisiones numéricamente iguales en generaciones distintas, el cierre diferido con edición posterior, el descarte de respuestas fuera de orden y la protección de recuperación en solo lectura. Persiste el aviso conocido de proc-macro-error2. Esta comprobación verifica el código observado, no constituye aprobación de la entrega ni certifica el backend real.

Antigravity debe cotejar 532b403 con su copia de trabajo, identificar los cambios legítimos y confirmar qué procesos y sesiones escriben sobre las rutas afectadas. Si el cotejo determina que no hay cambios adicionales, la validación contractual deberá cubrir exactamente el contenido preservado. Si hay diferencias, se incorporarán en una nueva entrega regular y se repetirán las pruebas afectadas. Mantener pendiente la revisión funcional en escritorio y la validación de archivos reales en las tareas de integración.

## Verificación posterior

En d0e17af no apareció un informe nuevo de cotejo de Antigravity en las fichas, la evidencia, las referencias locales o el árbol compartido. El informe del incidente y la evidencia previa a la intervención describen partes del contenido, pero no acreditan la procedencia de la entrega completa de 532b403. Se conserva la limitación de atribución del incidente.

El código, los recursos, los manifiestos y Cargo.lock coinciden con 532b403. Cargo metadata bloqueada, offline y filtrada para Windows MSVC resolvió los seis miembros. Se verificaron nuevamente los SHA-256 del respaldo y el bundle. No hay reservas activas. La revisión definitiva y cualquier regularización esperan el cotejo verificable del propietario. A-012 sigue REVIEW y A-013 TODO. TRAE continúa excluido de escrituras e integración.

## Mejoras futuras del protocolo

Registrar estas mejoras para planificación posterior al MVP. La recuperación actual y las entregas del editor usan el protocolo vigente.

- Validar automáticamente las transiciones de estado y sus dependencias. Exigir revisión identificada por commit y liberación de la reserva cuando corresponda.
- Verificar obligatoriamente los hashes de cada entrega antes de aceptarla, incluidos archivos añadidos, eliminados y renombrados. Conservar un manifiesto verificable asociado al commit.
- Detectar modificaciones directas del registro de reservas con un registro de operaciones verificable. Suspender nuevas reservas ante discrepancias y conservar la evidencia bajo bloqueo exclusivo.
- Separar la identidad verificada del agente del rol autorizado para reservar, revisar, integrar y recuperar. No confiar únicamente en un nombre de agente aportado como argumento.
- Mantener un historial auditable de operaciones administrativas con actor, autorización, estado anterior y posterior, commit y resultado. Excluir tokens y otros secretos del historial.
- Añadir pruebas de recuperación ante alteraciones externas, pérdida o corrupción del registro, carreras y expiraciones. Usar repositorios desechables y comprobar que se preservan archivos e historial.
