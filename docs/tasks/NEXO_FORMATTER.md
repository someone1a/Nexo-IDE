# Nexo Formatter

C-024 implementa el contrato y el backend. A-024 lo conecta al editor. Codex dirige arquitectura, integridad e integración, Antigravity implementa la UI y Copilot revisa independientemente los cambios de contrato y seguridad.

| Proveedor | Evaluación |
| --- | --- |
| Prettier | Evaluar HTML, CSS, SCSS, JS, TS, plantillas Angular, JSX/TSX, JSON y Markdown. Su runtime es opcional y ajeno al arranque del IDE. Confirmar soporte del parser y formato de rango con la versión concreta. |
| Biome | Preferir una evaluación inicial con binario nativo para HTML, CSS, JS y TS donde el soporte sea adecuado. Acreditar fidelidad, tiempo de ejecución y compatibilidad de configuración para la versión elegida. |
| Ruff | Evaluar formateo Python y soporte de rango según versión. |
| Rustfmt | Evaluar Rust por stdin y edición del lenguaje. Evitar invocar Cargo para formatear el workspace. |

[Prettier](https://prettier.io/docs/options) · [Biome](https://biomejs.dev/guides/formatter/) · [Ruff](https://docs.astral.sh/ruff/formatter/) · [Rustfmt](https://github.com/rust-lang/rustfmt)

## Contrato y seguridad

- Proveedor con identificador y capacidades por lenguaje: documento, selección y opciones admitidas. Detección asíncrona de ejecutables, ruta y versión. Instalar solo con consentimiento, procedencia verificable y revisión de licencia y redistribución. Los proveedores del sistema o del proyecto se eligen explícitamente.
- Ejecutar por solicitud en un trabajador fuera de GPUI, sin shell, con argumentos estructurados, stdin y salida acotada, tiempo límite y cancelación. Evitar procesos residentes. El IDE abre y edita sin Node.js instalado. Para proyectos no confiables, impedir que el proveedor cargue automáticamente código, plugins, binarios locales o configuraciones ejecutables. Usar configuración declarativa validada con autodetección deshabilitada cuando la herramienta lo permita. Si no puede garantizarse, desactivar el proveedor en ese contexto.
- Detectar configuraciones dentro del proyecto e informar la precedencia. Permitir valores de indentación, espacios, tabulaciones y longitud de línea según capacidades del proveedor. Preservar Unicode y política de CRLF. No entregar al proveedor permiso para sobrescribir el archivo. Ante fallo, timeout o salida inválida se conserva el original.
- Transportar identidad, generación, revisión, alcance y rangos UTF-8. Validar resultado y descartar respuestas obsoletas. Remapear cursor y selección sobre cambios válidos y aplicar en una sola transacción con Ctrl+Z. No alterar una composición IME en curso. Format on Save queda desactivado por defecto y usa la revisión vigente y el guardado seguro existente. Un fallo de formato ofrece guardar el original mediante el flujo normal.
- La integración futura somete las ediciones de LSP a los mismos controles de revisión, límites e integridad.

## Interfaz

Shift+Alt+F y menú contextual para documento, opción de selección solo si el proveedor la admite, selector predeterminado por lenguaje, estado de detección, errores y consentimiento ante instalación, configuración por usuario y proyecto y Format on Save.

## Developer Preview 0.1.0

Candidato opcional: formato manual de documento para HTML, CSS, JavaScript y TypeScript con un proveedor verificado, sin imponer instalaciones al usuario. Incluir solo si el flujo pasa pruebas de integridad y tiempo en producción, cumple licencias y no retrasa el gate. Selección, instalación guiada, Format on Save y adaptador LSP pueden seguir en una iteración posterior.
