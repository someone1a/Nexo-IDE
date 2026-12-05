# Nexo Extension Bridge

Propuesta estratégica posterior al MVP. Facilita la migración de extensiones de VS Code hacia Nexo IDE. El editor y su interfaz permanecen nativos en Rust. Electron, Chromium, WebView y Node.js quedan excluidos como dependencias obligatorias. La compatibilidad se evalúa por paquete, versión y capacidad.

## Resultados de migración

| Resultado | Alcance |
| --- | --- |
| Conversión automática | Convertir temas de interfaz, temas de sintaxis, paquetes de iconos y snippets cuando sus contribuciones sean declarativas y tengan equivalencia. El informe identifica recursos omitidos, equivalencias y pérdidas. Los derechos de cada recurso se verifican antes de convertir, instalar o redistribuir. |
| Adaptación parcial | Evaluar gramáticas TextMate con ejemplos y registrar divergencias de sintaxis y alcance. Mapear herramientas externas hacia LSP, DAP o procesos aislados cuando exista una interfaz disponible. Registrar requisitos del adaptador, permisos y pasos manuales. |
| Reimplementación manual | Inventariar los puntos de activación y las APIs de VS Code requeridas por extensiones ejecutables mediante análisis estático. Indicar lo comprobado y lo indeterminado. Las funciones sin equivalencia requieren una implementación con el SDK de Nexo o una extensión WebAssembly aislada. |

Un informe reproducible documenta el paquete y su versión, checksum, procedencia, licencias, contribuciones, requisitos de API, capacidades, bloqueos y pasos de migración. Las conclusiones declarativas y las verificadas con pruebas se identifican en el informe.

## Secuencia prevista

| Fase | Alcance futuro | Coordinación |
| --- | --- | --- |
| 5, base de extensiones | Sobre [C-052](C-052.md), definir SDK nativo, ABI versionada, runtime Wasm aislado y formato provisional .nexopkg. Definir manifiesto, capacidades explícitas, recursos, integridad y permisos revocables. El SDK nativo describe la API de Nexo. Las extensiones de terceros funcionales se ejecutan en el runtime aislado. | Codex diseña contratos y runtime. Antigravity revisa los contratos de presentación y estados de permisos. |
| 5, migración local | Tras contar con los contratos de extensión, planificar el analizador VSIX autorizado, lectura de package.json y contribution points, conversiones declarativas, evaluación TextMate, análisis estático de extensiones ejecutables y guías de migración. Evaluar adaptadores con los servicios LSP y DAP del plan. Definir CLI para analizar, importar, convertir, instalar y administrar. | Codex define el servicio compartido, códigos de salida y formato estructurado del informe. La GUI de importación y gestión se planifica sobre [A-052](A-052.md), con vista previa, permisos y errores. |
| 5–6, verificación y distribución local | Usar [C-053](C-053.md) como referencia para pruebas de aislamiento, cancelación y límites. En empaquetado y auditoría ([C-060](C-060.md), [C-062](C-062.md)), verificar instalación y desinstalación, firmas, integridad, procedencia y licencias con paquetes propios o autorizados. | Codex verifica los formatos, la cadena de confianza y el empaquetado. Antigravity verifica que la UI exponga permisos, origen y motivos de bloqueo. |
| Posterior a la estabilización | Evaluar Open VSX y un marketplace propio como integraciones opcionales, sujetas a autorización, condiciones aplicables y políticas de procedencia, retiro y actualización. | El usuario autoriza la integración de servicios y la publicación. Codex y Antigravity coordinan el catálogo, la instalación y los estados de confianza. |

La planificación del Bridge no agrega dependencias ni criterios retroactivos a las fichas activas. Los entregables adicionales se dividirán en fichas después del MVP.

## Límites de importación y contratos

- Analizar únicamente VSIX de fuentes autorizadas. Queda excluido el uso directo de Visual Studio Marketplace. Cada redistribución requiere autorización.
- Tratar VSIX, .nexopkg, metadatos y recursos como datos no confiables. Durante la importación queda prohibido ejecutar código desconocido, scripts de instalación o comandos de activación.
- Validar rutas normalizadas, colisiones, enlaces y entradas que intenten escapar del destino. Acotar entradas, expansión, tamaño, memoria, CPU y tiempo. Usar un área temporal aislada y publicar únicamente paquetes validados.
- Verificar integridad, firmas, procedencia, licencias y permisos antes de instalar y activar. Los procesos externos requieren autorización y límites explícitos. Wasm carece de acceso ambiente a archivos, red y procesos.
- Los contratos futuros cubren descriptor e informe versionados, estados de confianza, diagnósticos de conversión, vista previa, decisiones de permisos y operaciones de instalación, actualización, deshabilitación y retiro. La CLI y la GUI consumen el mismo servicio de núcleo.

Antigravity: cuando se planifiquen C-052 y A-052, revisar con Codex los contratos que consumirá la UI, incluidos los estados de los informes, las pérdidas de conversión y el consentimiento. Documentar el acuerdo y reservar las rutas compartidas antes de editar contratos o manifiestos.
