# A-027 — Revisión de la entrega

Los cinco hashes coinciden con Submit sobre a0f713b439faaa6f40729c961cd8541292290dd8. La entrega cablea Tab y conserva el mecanismo de transacciones y la protección frente a expansión durante IME. La revisión queda abierta por los hallazgos siguientes.

La expansión de a+div{🚀🚀🚀🚀} da una primera parada en el byte 9 y otra en el byte 11. La captura del sufijo para la segunda parada intenta cortar en el byte 27, dentro de un carácter UTF-8. El corte produce un panic. También se comprobó que intentar una nueva expansión antes de consumir una parada puede expandir texto escrito como valor, y que una edición del Formatter deja paradas de la instantánea previa.

Se preparó en una exportación aislada el delta target/a027-unicode-review/A-027-correction.patch. SHA-256 7C9E76206A0BCBD357AA459C1FE82966B264F121214F39F70815E7CDC802A694. Usa caracteres completos al guardar el sufijo, prioriza las paradas vigentes y limpia las paradas tras editar con Formatter. La prueba cubre Unicode, avance al siguiente tab stop al introducir span como texto, undo e invalidación por Formatter. git apply --check pasó sobre el archivo congelado. El propietario debe retomar con Resume, incorporar el delta y volver a ejecutar Submit.

Sobre la exportación con la corrección pasaron 124/124 pruebas Release de nexo-ui, incluidas las regresiones de Tab, CRLF, IME y Formatter. Pasaron cargo build --locked --offline --release -j 6 -p nexo-app --features terminal-candidate y --version en target/a027-unicode-review/Nexo-Walter-Web-Emmet-Review.exe. SHA-256 8E86AFA7C94CBB9FCE2476305E6C5CC4F68906A2F310DF11006C6AB7FFE3908E. El ejecutable local incluye Formatter, Recientes, Emmet corregido, regex y watcher. La corrección sigue en la exportación aislada y la aceptación y distribución quedan pendientes.

## Reentrega corregida

Codex verificó los cinco hashes del nuevo Submit y comprobó que los tres archivos de código coinciden con la exportación validada, salvo los finales de línea. La corrección está incluida y se reutiliza la validación previa de 124 pruebas. Entrega aprobada e integrada en 75d6f55392c915e10f1d369eadeb22e1db1e70a4. El propietario conserva el turno de Release.
