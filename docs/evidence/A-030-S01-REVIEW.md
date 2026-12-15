# A-030-S01 — Revisión independiente

Codex aprueba el delta 47bad2e52ff64b5dd45267c0e5c884dd450fcaa7 para A-030-S01. El contenedor flexible y las dimensiones relativas dan al lienzo un viewport utilizable. La barra solo se pinta cuando el área tiene tamaño efectivo, y su mínimo se acota a esa altura, lo que evita el panic documentado con scrollback.

La prueba GPUI de la entrega reproduce el fallo previo y ejercita el prompt y scrollback sintéticos, altura reducida y redimensionamiento. Se revisó el código de la prueba y el informe de Antigravity, con 96 pruebas y Clippy aprobados. Se reutilizó la validación gráfica del candidato d763323 de C-033-S02 con PowerShell y CMD reales. Se verificó el SHA-256 del ejecutable preservado. No se recompiló en esta revisión.

El alcance aprobado es el defecto del lienzo. Los requisitos de IME, latencia y distribución del candidato siguen en C-033-S02 y C-033.
