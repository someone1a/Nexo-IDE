# Nexo AI Bridge — Alcance estratégico

Nombre provisional. Planificación para la fase de IA después de Developer Preview 0.1.0. C-040 conserva el contrato de proveedores. C-043 y C-044 conservan el flujo de propuestas, permisos y validación. La futura ficha de Copilot complementará a C-041 y respetará las dependencias existentes. Esta planificación no habilita tareas ni incorpora dependencias.

## Arquitectura

- El editor nativo publica cambios y solicita sugerencias por un contrato Rust, con adaptadores para GitHub Copilot, APIs externas, modelos locales y endpoints propios. Cada adaptador anuncia capacidades como finalización inline, edición sugerida, chat o agente. Una capacidad ausente se muestra como no disponible.
- App ensambla el ciclo de vida, el transporte y la política de contexto. Usar trabajadores, colas acotadas, cancelación y timeouts. Asociar respuestas a proveedor, sesión, workspace, documento, generación y revisión. La UI GPUI conserva foco, selección y presentación.
- IA desactivada por defecto. Solo iniciar el proveedor tras habilitación explícita y selección del proveedor. Al deshabilitarlo o cerrar sesión, cancelar peticiones y terminar el proceso. El editor básico funciona sin binario, cuenta ni red. Un modelo local puede funcionar offline si su adaptador y artefactos están preparados.
- Seleccionar explícitamente archivos y otros datos que pueden salir del equipo. Aplicar exclusiones antes de sincronizar documentos, evitar contenido de recuperación y secretos, y mostrar a qué destino se envía el contexto. Sanitizar logs y avisar de eventos de uso que requiera el servicio.

## GitHub Copilot mediante interfaces oficiales

| Capacidad | Evaluación estratégica |
| --- | --- |
| Language Server SDK | Usar el GitHub Copilot Language Server oficial como proceso externo. Integrar el protocolo publicado con Rust. Fijar y verificar una versión antes de implementar. |
| LSP | JSON-RPC sobre stdio, inicialización, sincronización acotada y extensiones documentadas por GitHub. Identificar el cliente como Nexo IDE. Mantener separado el transporte de las reglas de edición. |
| Device Flow | Usar signIn y la finalización documentada del flujo, con confirmación del usuario y navegador del sistema. Validar el destino de autenticación y gestionar expiración, cancelación y signOut. Dejar las credenciales de Copilot en el flujo soportado por el proveedor. |
| Inline | Evaluar textDocument/inlineCompletion para ghost text. Tab acepta solo si hay una sugerencia vigente, el editor está enfocado y la tecla no pertenece a IME, navegación o indentación. Aplicar como transacción con undo y emitir la notificación oficial de aceptación solo tras aplicar el cambio. |
| Next Edit Suggestions | Evaluar textDocument/copilotInlineEdit como capacidad independiente. Mostrar rango y diff, validar revisión y posiciones UTF-8/UTF-16, y exigir aceptación explícita para reemplazos, eliminaciones o destinos distintos. |
| ACP y chat | Evaluar el modo ACP publicado para sesiones, mensajes de chat y eventos. Verificar la versión, el método oficial de arranque del binario nativo, la autenticación y las capacidades realmente disponibles para cada cuenta. Mantener chat y agente sujetos a esa validación. |
| Agente | En una etapa posterior, exponer solo herramientas mediadas por Nexo AI Bridge. Aplicar C-043 antes de permitir cambios reales. Si el proveedor puede escribir o ejecutar al margen de la política y el aislamiento, deshabilitar su modo agente. |

El Device Flow y las notificaciones LSP de Copilot no implican capacidades idénticas en ACP. Verificar cada transporte por separado con una versión oficial y una cuenta autorizada. Respetar suscripción, cuotas, límites y políticas de organización. Usar únicamente métodos oficiales y documentados, sin identidad de VS Code, interfaces privadas ni mecanismos de evasión. [Repositorio de GitHub](https://github.com/github/copilot-language-server-release) · [ACP](https://agentclientprotocol.com/get-started/introduction)

## Permisos y distribución

- Las propuestas de escritura pasan por diff, aprobación explícita, revalidación de revisiones y rutas confinadas. Las peticiones de comandos requieren mostrar ejecutable, argumentos, directorio y permisos, y obtener consentimiento específico. Separar lectura, escritura, red y ejecución. El proceso del proveedor no debe tener una vía paralela para eludir esos controles.
- Mantener claves de otros proveedores en el almacén de credenciales del sistema. Evitar tokens en archivos de configuración, argumentos, logs y variables heredadas innecesarias. Gestionar revocación y borrado según el flujo oficial de cada proveedor.
- Evaluar binarios oficiales por plataforma y arquitectura, con origen, versión, hash, firma cuando exista, avisos y procedimiento de actualización. Preferir el binario nativo verificado para mantener Node.js fuera de los requisitos del editor. El inicio, aprovisionamiento y actualización del proveedor requieren autorización expresa.
- Revisar la licencia del artefacto exacto, sus componentes de terceros y los términos del servicio y distribución. El repositorio publica una licencia MIT. La decisión de incorporar o redistribuir un binario exige revisar sus avisos y condiciones propias. Si no se autoriza incluirlo, evaluar aprovisionamiento oficial opcional o mantener la capacidad deshabilitada. [Licencia del repositorio](https://github.com/github/copilot-language-server-release/blob/main/LICENSE) · [Distribuciones oficiales](https://github.com/github/copilot-language-server-release/releases) · [Términos de GitHub Copilot](https://docs.github.com/en/site-policy/github-terms/github-terms-for-additional-products-and-features#github-copilot)

## Orden de validación futura

1. Contrato neutral con proveedor falso y comprobaciones de editor offline sin actividad de IA.
2. Adaptador oficial con autenticación, finalización inline, cancelación, edición obsoleta, cuotas y exclusiones.
3. Next Edit Suggestions con diffs y validación de revisiones, precedencia de Tab e IME y undo.
4. Chat ACP con capacidades verificadas. Activar modo agente solo tras probar confinamiento, aprobación, denegación y revocación para escritura y comandos.

## Evaluación documental del 7 de diciembre de 2026

- **Chat**. El SDK oficial ofrece cliente Rust, sesiones y streaming. El código del SDK está bajo MIT. Evaluar además ACP según las capacidades que anuncie una versión oficial. Verificar por separado la licencia y los términos del runtime exacto, su distribución y el aislamiento efectivo. [SDK oficial](https://blog.github.com/changelog/2026-06-02-copilot-sdk-is-now-generally-available/) · [Licencia](https://github.com/github/copilot-sdk/blob/main/LICENSE)
- **Autenticación**. El SDK documenta OAuth de usuario con suscripción/plan habilitado, tokens compatibles y autenticación organizativa sujeta a políticas. El Language Server documenta su propio flujo y cierre de sesión. El diseño de escritorio requiere una activación explícita y evita que se seleccionen automáticamente credenciales de entorno o de otras herramientas. No se probaron cuentas, red del proveedor ni autenticación. [Autenticación SDK](https://docs.github.com/en/copilot/how-tos/copilot-sdk/auth/authenticate) · [Protocolo LSP oficial](https://github.com/github/copilot-language-server-release)
- **Inline y edición**. Evaluar `textDocument/inlineCompletion` para texto sugerido y `textDocument/copilotInlineEdit` para propuestas de edición. Para instrucciones en chat, transformar el resultado en propuesta vinculada a revisión. Mostrar diff antes de editar y permitir aceptación por archivo y fragmento cuando se pueda aplicar y revalidar cada parte de forma independiente. Rechazar cambios obsoletos y rutas fuera del workspace. [Copilot Language Server](https://github.com/github/copilot-language-server-release)
- **Modo sin IA**. Sin sesión, descarga, sincronización, procesos, telemetría de proveedor ni credenciales. El editor mantiene sus funciones locales. Probar desactivación y cierre, cancelación, exclusiones y permisos con un proveedor falso en la fase correspondiente. Cualquier integración real sigue pendiente de autorización y verificación del runtime, términos, cuotas y capacidades por cuenta.
