# A-026 — Revisión técnica de la entrega

Se revisaron el delta de edición y el módulo web de la entrega congelada. Se reutiliza la evidencia de Antigravity de 74 pruebas aprobadas y Clippy dirigido. La evidencia cubre transacciones, Unicode, CRLF e IME en el modelo.

Cambios solicitados. En `compute_char_edit`, un cierre existente de paréntesis, corchete o llave se omite en cualquier contexto distinto de comentario. Por ejemplo, ante `const x = "a|)";` escribir `)` mueve el cursor sobre el cierre literal y pierde la inserción solicitada. Limitar el sobrepaso al contexto sintáctico pertinente y añadir una regresión con texto literal. La ruta de escritura ordinaria también llama al escáner léxico antes de comprobar si el carácter tiene gesto asociado. Descartar primero los caracteres ordinarios para evitar ese costo en cada pulsación. Validar Angular con plantillas externas, incluido el nombre convencional corto empleado por proyectos recientes, y comprobar IME en el candidato de producción.

La entrega permanece congelada y requiere que Antigravity corrija mediante Resume y vuelva a entregar o acuerde el traspaso de las rutas. A-020 sigue siendo un gate de integración de A-026.
