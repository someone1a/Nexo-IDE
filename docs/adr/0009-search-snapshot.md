# 0009 — Conservar la instantánea de búsqueda regex

Estado propuesto para C-021-S01. Codex integra el proveedor de escritorio y Antigravity revisa el consumo del resultado en la UI.

SearchQuery mantiene su recorrido confinado y los límites existentes. La variante visit_global entrega el rango junto con una referencia a la instantánea que lo produjo. El adaptador de escritorio transmite una referencia compartida por archivo en el canal acotado. Sigue existiendo la búsqueda literal con el flujo previo.

La UI muestra el texto de esa instantánea. Al navegar o reemplazar, compara el texto vigente con la instantánea de origen, además de comprobar rangos y revisión del editor. El guardado de disco mantiene la comparación contra el contenido esperado. Esto cubre expresiones dependientes del contexto, como un ancla de inicio de línea, incluso si el texto coincidente permanece en el mismo desplazamiento.
