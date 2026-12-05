# ADR 0002 — GPUI, plataformas y política de integración

Estado: propuesta de C-003, pendiente de revisión independiente.

## Framework y plataformas

El spike usa GPUI 0.2.2 y se incorpora al workspace como el binario `nexo-gpui-spike`. Windows x64 MSVC es el entorno gráfico de referencia. Requiere Rust estable, Visual Studio C++ Build Tools y Windows SDK con `rc.exe` y `fxc.exe`. Linux y macOS validan el núcleo en CI. La UI en esas plataformas requiere evidencia propia antes de declararse soportada.

Desde una consola de desarrollador de Visual Studio x64, compilar con `cargo +stable-x86_64-pc-windows-msvc build --locked --release -p nexo-ui`. Ejecutar `target/release/nexo-gpui-spike.exe` en una sesión de escritorio. La CI compila y prueba en Windows. La verificación de ventana, entrada, DPI y GPU se registra aparte.

## Código abierto y dependencias

Nexo IDE se desarrolla como proyecto de código abierto. La licencia del proyecto y la publicación se deciden por separado. El código externo adaptado identifica origen, versión, autoría, licencia y cambios, y conserva el texto de licencia y avisos aplicables.

Los cambios al lockfile se revisan por plataforma. Para una incorporación o actualización, registrar el grafo activo con `cargo metadata --locked --filter-platform <target>`, origen, versión, licencias y auditoría de avisos de seguridad. Las revisiones de distribución usan el grafo y los artefactos reales del release. Las dependencias del spike y el ejemplo adaptado se documentan en A-002.

## Arquitectura y rendimiento

La interfaz es nativa. Electron, Chromium y WebView quedan excluidos como base de la UI. Mantener las dependencias gráficas fuera del núcleo y priorizar latencia de edición, uso de RAM y trabajo acotado en segundo plano.

Reutilizar los artefactos de Cargo dentro de una sesión y entre pasos compatibles de CI. Conservar el mismo perfil, target y lockfile durante las comprobaciones. Limpiar o recompilar desde cero para una medición cuando el protocolo de esa medición lo requiera.

En cada hito relevante, conservar comandos, commit, SO, hardware, perfil, versiones, datos de entrada y repeticiones. Medir arranque hasta el primer frame interactivo, memoria y CPU en reposo y, cuando haya editor real, latencia de edición y archivos grandes según el plan maestro. Informar condiciones frías y calientes por separado.
