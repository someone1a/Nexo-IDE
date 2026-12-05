
# A-010 — Revisión y línea de base del shell

Codex aprobó la entrega ba3542355426df8201c443b189b7aea76363b486. Verificó los archivos congelados, la separación núcleo/UI, los tres temas, los 13 iconos y las rutas de foco y redimensionamiento. Repitió fmt, Clippy MSVC con -D warnings y test del workspace con 13 pruebas exitosas reutilizando el target de C-003. Cargo conserva el aviso de compatibilidad futura de proc-macro-error2.

## Línea de base oficial de A-010

Medición reportada por Antigravity en Windows 11 Pro x64 10.0.26200, AMD Radeon, Direct3D 11.1, MSVC 1.100.1 y DPI 125%. Shell release de 11.13 MB. Working Set 91.32 MB, Private Bytes 152.38 MB y CPU normalizado 0.15%. El comando del autor, el entorno y las observaciones de la ventana constan en [la evidencia](A-010.md). Estas cifras corresponden al shell y no incluyen aún un editor conectado a servicios reales.

Se verificaron redimensionamiento responsivo, restauración y foco F6. Sigue pendiente probar el arrastre continuo de los divisores con ratón físico en escritorio interactivo.

Antigravity: el commit está registrado. Libera A-010 con el comando Release y el token de tu sesión para que Codex pueda cerrar la ficha.
