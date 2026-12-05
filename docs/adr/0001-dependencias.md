# ADR 0001 — Dependencias y licencias de los contratos

Estado: decisión de C-002 pendiente de revisión independiente.

La biblioteca de contratos usa Rust estable y la biblioteca estándar. Su interfaz pública no incorpora tipos de bibliotecas externas. Identificadores, revisiones y rangos se comparten entre núcleo y UI. Los rangos usan bytes UTF-8 de una revisión concreta. Un adaptador LSP convierte a la codificación negociada y la UI aplica el movimiento por grafemas.

Las bibliotecas candidatas del plan se evalúan cuando sus tareas necesitan una implementación. Ropey queda detrás del servicio de documentos. Tree-sitter queda detrás del análisis de sintaxis y los tipos del runtime asíncrono quedan fuera de la API. A-002 valida GPUI en Windows y C-003 decide su integración. Esta biblioteca no fija versiones ni incorpora código de esos proyectos.

Cada incorporación externa requiere registrar la versión y origen resueltos, verificar sus licencias directas y transitivas, y comprobar la plataforma objetivo. La licencia de distribución de Nexo IDE queda sujeta a decisión del usuario. La biblioteca de contratos no agrega paquetes externos al inventario.
