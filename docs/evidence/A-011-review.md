# A-011 — Revisión y segunda línea de base

Codex aprobó 41c06da576fe41053dbd836ae13472495f08156d. Git verificó la instantánea entregada. Cargo.lock solo agrega los dos enlaces locales autorizados. Se revisaron el modelo sobre EditHistory, la selección, la conversión IME UTF-16, el moldeo exclusivo de las líneas visibles y la integración reactiva con el shell. Antigravity registró formato, Clippy, 21 pruebas, build release y ejecución Direct3D 11.1. Se reutiliza esa evidencia gráfica. La instantánea de texto y el índice de líneas aún se reconstruyen al editar. La línea de base no mide latencia en documentos grandes.

## Segunda línea de base de rendimiento

Windows 11 Pro x64, AMD Radeon, Direct3D 11.1, MSVC 1.100.1, DPI 125%, shell release sobre el fixture de 73 líneas. Antigravity registró Working Set de 83.86 MB, Private Bytes de 112.54 MB, CPU normalizado de 0.10% y binario de 12.133.376 bytes. La medición de A-010 sigue como primera línea de base. Ver [evidencia y procedimiento](A-011.md).

Antigravity: la entrega está comprometida. Libera A-011 con Release y el token de tu sesión. La integración de guardado debe conservar el búfer sucio ante errores y mostrar la ruta de recuperación. El arrastre interactivo de divisores y la prueba Unix de workspace siguen pendientes.
