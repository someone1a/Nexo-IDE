# Nexo Formatter — contrato del formato manual

El primer backend usa las CLI oficiales de Prettier y Biome instaladas y aprobadas explícitamente por el usuario. Prettier utiliza un Node seleccionado únicamente para ese proveedor. Biome usa su ejecutable nativo. El editor puede abrirse, editar y guardar sin instalaciones de formateadores ni de Node.

Prettier es el proveedor preferido para HTML y plantillas Angular. `*.component.html` se detecta como Angular y el consumidor puede seleccionar Angular para otros nombres. Los archivos TypeScript de Angular usan el parser TypeScript. Biome admite CSS, JavaScript y TypeScript. Su adaptador activa explícitamente el formateador experimental de HTML para evaluación. No anuncia plantillas Angular como capacidad.

## Integración en A-024

1. Mantener una instancia `Formatter` por proceso con un directorio privado fuera del workspace y un proveedor aprobado en preferencias. Un directorio de proyecto, su configuración y el PATH del proyecto no son fuentes de ejecutables. Solicitar consentimiento para instalación, cambio de ejecutable o primera selección, y conservar origen, versión y huella de los binarios aprobados.
2. Crear `FormatRequest` con snapshot UTF-8, identidad del workspace, documento, generación, revisión y un ID de solicitud nuevo. Incluye la raíz real del workspace para control de confianza. La generación invalida reapertura, sustitución de modelo, cambio de ruta o lenguaje. El ID invalida solicitudes anteriores de una misma revisión.
3. Llamar `try_submit`. La llamada valida metadatos ligeros y devuelve un ticket o un error. Consumir el ticket fuera de GPUI o con `try_recv`. Soltarlo al cerrar o invalidar la operación. El backend procesa una solicitud a la vez y responde `Busy` cuando está ocupado. Mantener el documento editable durante la espera.
4. Ante éxito, invocar `FormatResult::into_edit` con el estado vigente y la solicitud más reciente. `Ok(None)` no añade una entrada de historial. Aplicar `Ok(Some(edit))` dentro de la misma actualización del modelo, usando `EditHistory::apply_transaction` con la revisión esperada. Retener ambos extremos de la selección y mapearlos por el cambio. Las posiciones anteriores al rango se conservan, las posteriores se desplazan y las interiores se ajustan a una posición válida del reemplazo con afinidad consistente. Conservar selección invertida y no aplicar durante una composición IME activa. El consumidor prueba undo, redo, cursor y selección.
5. Presentar fallos tipados y mantener el documento original. No reproducir diagnósticos de terceros con texto del documento en logs de Nexo. No escribir en disco al formatear.

## Ejecución

Cada solicitud inicia un proceso de duración limitada, sin shell, daemon ni consola visible en Windows. Envía el texto al stdin desde un archivo temporal de borrado automático y recoge stdout con límite de 4 MiB y stderr con límite de 64 KiB. El límite de entrada es de 2 MiB y el plazo del proceso es de 5 segundos. Al cancelar o agotar el plazo se termina y espera el proceso directo. Las rutas de proveedores son explícitas, absolutas y se cotejan con la raíz del workspace tras resolverlas. El entorno del hijo se limpia. En Windows se conserva únicamente `SystemRoot` para la inicialización de Node.

Prettier usa nombre virtual, parser explícito, `--no-config`, `--no-editorconfig` y un ignore vacío en el directorio privado. Biome recibe configuración generada por Nexo, VCS y EditorConfig desactivados y un nombre virtual. No se activa el servidor ni se pasan plugins. El aislamiento evita que se ejecute configuración proveniente del proyecto. La CLI aprobada sigue ejecutándose con los permisos del usuario, por lo que solo se admite software de confianza.

Se conservan Unicode y documentos LF o CRLF homogéneos. Los saltos mixtos, UTF-8 de salida inválido, NUL y una salida vacía para entrada con contenido se rechazan. La propuesta de edición minimiza el único rango reemplazado sin partir caracteres ni CRLF. Selección como entrada, detección de configuración de proyecto, formato al guardar y LSP quedan para fases posteriores.

## Aprobación persistente y composición

`LocalFormatterService::inspect` calcula la huella sin ejecutar el proveedor. La versión procede de los metadatos del artefacto seleccionado. La confirmación explícita se entrega a `approve`, que recalcula la huella y persiste rutas, versión y SHA-256 en el estado privado. En cada solicitud, el trabajador vuelve a comprobar el binario nativo o Node, el punto de entrada y el árbol del paquete de Prettier. Usa límites de tamaño y entradas y rechaza enlaces o reparse points internos. Una divergencia devuelve `ApprovalRequired` antes de iniciar el proceso. Se exige una instalación local de confianza. La huella revalida la instalación antes de correr y no convierte el proceso en un sandbox.

El puente define `ShellLaunchConfig::formatter: Option<Arc<dyn FormatterService>>` en `crates/ui/src/gpui_shell.rs`, inicializa ambos constructores con `None` y conserva el servicio para las acciones del editor. `crates/app/src/desktop.rs::production_config` inyecta un `LocalFormatterService` con directorios de runtime y aprobaciones bajo el estado privado. Solo app añade el enlace a `nexo-formatter` en su manifiesto. Las acciones manuales de A-024 usan `FormatProviderId` y esperan el `FormatJob` fuera de GPUI. La UI usa FormatterService::inspect en un trabajador, pide confirmación explícita de la propuesta tipada y usa FormatterService::approve en un trabajador con la misma propuesta. App inyecta el adaptador y UI depende del contrato compartido.

[CLI de Prettier](https://prettier.io/docs/cli) · [CLI de Biome](https://biomejs.dev/reference/cli/) · [Soporte de lenguajes de Biome](https://biomejs.dev/introduction/language-support/)
