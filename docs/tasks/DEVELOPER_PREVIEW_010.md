# Developer Preview 0.1.0 — Distribución privada

Hito posterior a v0.1.0-mvp. Producir una edición privada para testers de Windows x64 con la arquitectura nativa. El tag del MVP sigue siendo el punto independiente de recuperación. Conservar los artefactos de la preview localmente hasta autorización expresa de entrega. Sin release, tag ni publicación remota.

## Requisitos de entrada

- C-022-S01 y A-022-S01 integradas. Desde una raíz nueva, el explorador crea archivos y carpetas, abre los archivos nuevos, renombra con actualización de rutas de documentos abiertos y elimina mediante confirmación explícita. Conserva documentos pendientes, protege rutas y destinos, actualiza árbol y Quick Open y ejecuta disco fuera del hilo gráfico.
- C-020 y A-020 integradas. Resaltado de sintaxis básico según sus contratos, comprobado sobre los lenguajes que las fichas declaren soportados y con el tema activo.

## Empaquetado y aceptación

- Instalador Windows x64 y ZIP portable del mismo build. Identificar versión 0.1.0 y canal Developer Preview en metadatos, binario, instalador, nombres de archivo y documentación. Registrar commit y SHA-256 del binario y de ambos paquetes.
- Incorporar el icono oficial aprobado por Antigravity en el ejecutable, instalador y accesos directos correspondientes.
- Verificar instalación, arranque y desinstalación en una instalación limpia de Windows x64 sin Rust, Cargo, Visual Studio ni otras herramientas de desarrollo. Validar también extracción y arranque del ZIP en esa instalación.
- El desinstalador retira componentes registrados, accesos directos y binarios instalados. Preserva workspaces, recuperaciones y datos del usuario salvo elección explícita documentada. Verificar reinstalación y ausencia de entradas huérfanas del instalador.
- Probar el flujo de crear, editar, guardar, reabrir, renombrar y quitar con confirmación, además de Quick Open y una muestra de resaltado. Usar datos desechables.
- Entregar a los testers instrucciones de instalación, uso portable y desinstalación, requisitos, limitaciones conocidas y un canal voluntario de reporte. Indicar cómo adjuntar un informe reproducible y revisar los datos privados antes de compartirlo. Sin envío automático de telemetría o archivos.

Codex prepara instalador, ZIP, metadatos, hashes y validación en Windows limpio. Antigravity aporta y revisa el icono oficial y valida la experiencia de escritorio. La preview reutiliza el trabajo de C-060 para Windows y las fichas del explorador y resaltado. Si el calendario de C-060 queda detrás de la preview, encapsular la entrega Windows privada como C-060-S01, reutilizable en C-060, sin adelantar las tareas de distribución general.

## Criterio obligatorio — Arranque gráfico de producción sin consola

El gate de Developer Preview 0.1.0 exige un ejecutable Windows x64 de producción con subsistema PE Windows GUI. Al abrirlo por doble clic, mediante un acceso directo o desde la versión portable, no debe abrir, mostrar ni mantener una consola. Durante el uso normal no deben aparecer ventanas de CMD, PowerShell ni consolas de procesos auxiliares. El instalador y el desinstalador deben cumplir la misma condición, incluso al ejecutar sus opciones auxiliares.

Evaluar el atributo de crate siguiente en crates/app/src/main.rs para el binario gráfico de Windows. Limitarlo además a la característica desktop si el mismo punto de entrada compila una variante de consola y verificar el subsistema del binario efectivamente empaquetado:

    #![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

El atributo cambia el subsistema del ejecutable principal. Las rutas gráficas no deben invocar shell y los auxiliares de consola imprescindibles deben lanzarse sin ventana, con salida y código de retorno controlados. Evaluar un auxiliar gráfico nativo o creación de proceso con CREATE_NO_WINDOW para la integración opcional de PATH, y comprobar tanto instalación como desinstalación. Mantener el diagnóstico por stdout y stderr en desarrollo. Reservar el comando nexo para una entrada CLI separada, con help, versión, salida redirigible y códigos de retorno comprobables, capaz de lanzar el editor sin crear otra consola.

Inicializar el registro local de arranque antes de GPUI. Usar una ruta de diagnóstico bajo LOCALAPPDATA y mantener --log-file. Ante un fallo crítico controlable mostrar un diálogo nativo, guardar el detalle en un archivo local y devolver un código de error. Si no se puede escribir el log, el diálogo debe informarlo. Los errores anteriores a main, incluidos fallos del cargador por DLL ausentes, requieren un gate de dependencias y una prueba separada en Windows limpio. El registro y el diálogo de la aplicación no pueden manejar un fallo anterior al inicio de su proceso.

Verificar como usuario estándar en Windows x64 limpio, sin Rust, Cargo, Node.js, Python, Git ni Visual Studio. Cotejar arquitectura y subsistema del PE, inventariar las dependencias DLL, incluidas VCRUNTIME140.dll e icuuc.dll, y validar un mecanismo de despliegue permitido para las dependencias que falten. Ejecutar por doble clic las variantes instalada y portable y comprobar abrir, editar, guardar y reabrir sin consola. Probar el fallo crítico controlado y la disponibilidad del diagnóstico. Observar también instalación, actualización y desinstalación, con PATH habilitado y deshabilitado, sin consolas visibles. Verificar nexo desde una terminal existente y registrar hash, versión de Windows, cuenta, resultado y logs. No reutilizar el tag v0.1.0-mvp para el candidato.

## Decisiones técnicas aprobadas

### A-022-S01 — Explorador
- Invalidar enumeraciones obsoletas con secuencias independientes por directorio y para el índice de Quick Open.
- Actualizar rutas de pestañas mediante sustitución de prefijos por componentes, incluidos descendientes de carpetas renombradas y cambios de casing de Windows. Conservar TabId, historial, selección y búfer.
- Proteger las rutas afectadas de operaciones incompatibles en curso. Revalidar la identidad del workspace y el resultado antes de aplicar cambios.
- Hacer visible y documentar la recuperación local. Evaluar el contrato de una operación Restore segura con verificación de identidad y rechazo atómico de destinos existentes. La evaluación no autoriza incorporar Restore a la entrega ya preparada.

### C-020 / A-020 — Resaltado de sintaxis
- Preferir Tree-sitter incremental con Ropey como fuente de texto, en trabajadores fuera del hilo gráfico.
- Asociar resultados con la identidad, generación y revisión de cada documento. Emitir capturas semánticas independientes del tema y renderizar únicamente el rango visible.
- Mantener Unicode, CRLF, IME, undo y redo en las regresiones de aceptación.
- Primera tanda: HTML, CSS, JavaScript, TypeScript, JSON, Python y Rust.
- Segunda tanda: Markdown, TOML y YAML, tras validar la primera.

### Instalador y ZIP
- Evaluar Inno Setup y adoptarlo si la licencia y los requisitos son compatibles.
- Instalar Windows x64 por usuario bajo LOCALAPPDATA, con AppId estable, icono oficial, Menú Inicio, acceso directo opcional, PATH de usuario opcional y reversible y desinstalador.
- Preservar preferencias durante actualización y desinstalación. Empaquetar el mismo binario en el instalador y el ZIP portable.
- Comprobar VCRUNTIME140.dll e icuuc.dll sobre el candidato final. Validar instalación, actualización, desinstalación y ZIP en Windows limpio sin herramientas de desarrollo.
- Registrar SHA-256, notas de versión y limitaciones conocidas. Conservar la documentación para testers y el reporte voluntario de errores ya definidos en el borrador del hito.
