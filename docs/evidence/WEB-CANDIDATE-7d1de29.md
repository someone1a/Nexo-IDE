# Candidato web local 7d1de29 para Walter

Artefacto target/walter-web-7d1de29/Nexo-Walter-Web.exe. SHA-256 BA6D6C453F35AF3BEADB3CB989ED3D3CEC9B6E77262971CCC7467DFDCBEA430C.

Se verificó el árbol de fuentes limpio antes y después de compilar 7d1de292206d99c23f9c6e698adc91306fe2daa2. Pasaron cargo build --locked --offline --release -j 6 -p nexo-app --features terminal-candidate con el SDK Windows x64 y la invocación del ejecutable con --version. La suite Release de nexo-ui pasó 107/107 para el delta de búsqueda.

El binario incorpora la búsqueda literal del workspace con vista previa y la terminal optativa con la corrección de Space. Permite probar el flujo de edición y ejecutar herramientas de Angular desde la terminal. Quedan pendientes las comprobaciones manuales de ese flujo específico en este binario, el cableado LSP en GPUI, Git, recarga automática y regex real. Los gates de Developer Preview y la autorización de distribución siguen vigentes.
