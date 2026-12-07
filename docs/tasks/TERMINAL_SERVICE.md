# TerminalService — contrato de diseño para A-030

App inyecta un servicio opcional. Construir el servicio y montar el shell son operaciones inertes. La primera petición explícita de apertura crea la sesión. A-030 puede usar un doble determinista y comentar este contrato mientras C-030 prepara los tipos compartidos. C-030 publica y prueba la API Rust en nexo-contracts y registra el ADR al incorporar el backend.

| Operación | Semántica |
| --- | --- |
| open(request) | Encola una apertura y devuelve un identificador opaco y estable. La solicitud tiene shell elegido, directorio de trabajo del workspace aceptado y dimensiones válidas en celdas. |
| input(id, input) | Encola texto UTF-8, pegado o una tecla con modificadores. El backend codifica teclas, Ctrl+C y pegado según modos activos. |
| resize(id, size) | Encola dimensiones positivas y acotadas. Puede agrupar redimensionamientos pendientes de la misma sesión sin perder el último. |
| snapshot(id, viewport) | Solicita una vista acotada de pantalla o historial por rango de filas. Entrega datos inmutables con revisión y base del historial para recuperar tras agrupar notificaciones. |
| close(id) / shutdown() | Encola el cierre idempotente de la sesión o de todas las sesiones. Avisar cuando el cierre y la recolección se completen o si fallan. |

Las operaciones en la UI retornan inmediatamente. Usar un receptor acotado con eventos Opened, FrameChanged, Exited, Closed y Failed por identificador. FrameChanged comunica la revisión más reciente y puede agruparse. Los estados terminales también están disponibles en el estado consultable ante saturación del receptor. No descartar la entrada de forma silenciosa: devolver errores tipados para cola llena, sesión inválida, límites, plataforma o shell no disponible y fallos de proceso. La UI ignora revisiones viejas y estados de sesiones cerradas. Cambiar de pestaña conserva la sesión.

Una vista contiene filas identificables, celdas con texto, ancho y continuación de celdas anchas, colores ANSI de primer plano y fondo, atributos, posición y visibilidad del cursor, dimensiones y datos suficientes para selección y copia desde el viewport. Los colores por defecto y la paleta se resuelven con el tema. Acotar filas y bytes de historial, dimensiones, cantidad de sesiones y tamaño de entradas. Las pruebas deben forzar cada límite. La UI ajusta o limpia selección si se expulsan sus filas. La pantalla alternativa conserva la semántica del emulador y no añade sus cuadros al historial principal.

C-030 concentra PTY, análisis de salida, escritura y espera en trabajadores. ConPTY en Windows, PTY Unix en Linux/macOS. PowerShell y CMD en Windows, Bash y Zsh donde estén instalados según la plataforma. Iniciar el ejecutable elegido con argumentos estructurados. Salida del proceso se trata como datos y la terminal no permite que una secuencia escriba en el portapapeles o abra enlaces automáticamente. Al cerrar, iniciar parada dentro de un plazo, terminar el grupo de procesos o Job Object según plataforma y recoger el proceso. Probar también un hijo persistente y cierre bajo salida continua.

## Componentes evaluados

- **alacritty_terminal 0.26.0 (Apache-2.0)**. Incluye cuadrícula, scrollback, estado VT y backend PTY con bucle de eventos. Primera opción para un prototipo con su propio transporte y sin duplicar dependencias. Medir costo de compilar y enlazar, revisar MSRV, adaptar entrada, dimensiones y eventos a Nexo y comprobar control de proceso por plataforma. [Crate y manifiesto](https://docs.rs/crate/alacritty_terminal/0.26.0/source/Cargo.toml)
- **portable-pty 0.9.0 (MIT)**. API de PTY multiplataforma, resize y handles de proceso, sin emulación. Alternativa de transporte si el backend de Alacritty no da el control de ciclo de vida necesario. Combinar entonces con su modelo de terminal, sin iniciar dos PTY por sesión. [Crate y manifiesto](https://docs.rs/crate/portable-pty/0.9.0/source/Cargo.toml)
- **vte 0.15.0 (Apache-2.0 o MIT)**. Parser reutilizado por Alacritty. Su bajo costo de dependencias deja a Nexo el trabajo de cuadrícula, modos, cursor, ancho Unicode e historial. No se propone como motor autónomo. [Crate y manifiesto](https://docs.rs/crate/vte/0.15.0/source/Cargo.toml)

Validar en C-030 ANSI, Unicode ancho/combinado, entrada interactiva, resize, sesiones aisladas, scrollback y cierre. Ejecutar smokes con Angular CLI, npm, Git y Cargo, y registrar plataformas y shells probados. En C-033 medir arranque sin PTY y recursos con una y varias sesiones y validar el recorrido Angular.
