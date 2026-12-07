# Hito inmediato — una aplicación Angular desarrollada en Nexo IDE

El recorrido de aceptación empieza en un workspace vacío y termina con una aplicación Angular con rutas, componentes, estilos y pruebas. Desde Nexo, abrir la carpeta, crear el proyecto con Angular CLI, instalar dependencias con npm, editar TypeScript, plantillas y estilos, buscar referencias, iniciar `ng serve`, ejecutar pruebas y build y revisar los cambios de Git. Registrar la versión de Angular/Node, la plataforma, los comandos, el resultado y las limitaciones. La vista previa de Angular usa su servidor de desarrollo.

1. Terminal integrada tiene prioridad alta. C-030 desarrolla el backend desde la base del MVP. A-030 puede desarrollar la interfaz con el [contrato TerminalService](TERMINAL_SERVICE.md) y un doble determinista. C-033 verifica el cableado de producción y los procesos junto con Git y LSP y conserva C-023 como gate.
2. C-021 conserva búsqueda global. La interfaz usa rutas y rangos del servicio, cancela consultas obsoletas y previsualiza el reemplazo. C-034 conserva Live Server para archivos estáticos locales con escucha en loopback, confinamiento y parada explícita. `ng serve` cubre compilación y recarga Angular.
3. A-024 y A-025 pueden implementar contra los contratos existentes. Sus criterios de producción conservan los respectivos cierres de C-024-S01 y C-025-S01. A-027-S01 puede implementar un motor Emmet autónomo con rutas disjuntas. La acción del editor y su integración permanecen en A-027.
4. La [evaluación de IA](NEXO_AI_BRIDGE.md) es documental. El recorrido Angular se verifica con IA desactivada.

El índice y las fichas gobiernan la disponibilidad. Reservar rutas exactas. Reutilizar la evidencia de pruebas focalizadas y combinar el chequeo de producción de resaltado, edición web y cambios de workspace en un candidato trazable cuando estén disponibles las entregas.
