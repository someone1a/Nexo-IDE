# Límites iniciales entre núcleo y UI

C-001 fija las reglas de integración previas a la API pública. C-002 debe definir y probar los tipos y servicios concretos.

- `app` ensambla los servicios y la interfaz. El núcleo no importa tipos de UI ni conoce el framework gráfico.
- UI accede al núcleo a través de tipos Rust y servicios públicos. El trabajo bloqueante se ejecuta fuera del hilo gráfico. Los flujos de eventos usan canales acotados, cancelación, errores tipados y límites de recursos.
- El núcleo mantiene una representación canónica de posición. Los adaptadores LSP convierten explícitamente a la codificación negociada. La interacción visual respeta grafemas.
- Los servicios de archivos detectan conflictos de escritura y preservan los límites del workspace ante enlaces simbólicos. Archivos grandes y binarios requieren manejo explícito.
- Cualquier cambio a un contrato compartido requiere ADR, revisión del consumidor y actualización de pruebas.
