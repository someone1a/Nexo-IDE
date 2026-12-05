# Nexo IDE — Especificación visual y de interacción original (`A-001`)

Documento normativo para la interfaz gráfica nativa de **Nexo IDE** escrita íntegramente en Rust. Define la anatomía del shell, los paneles, el modelo de navegación y foco, los design tokens, el sistema tipográfico y de espaciado, el mapa de teclado, el catálogo de estados, la iconografía original y los requisitos de accesibilidad y escalado DPI, sin modificar el núcleo ni introducir dependencias de UI en los crates centrales.

---

## 1. Identidad, principios y límites arquitectónicos

1. **Identidad propia:** Nexo IDE es un entorno nativo original. No reutiliza marcas, nombres comerciales, iconografía ni código de Microsoft/VS Code ni usa Electron o WebView.
2. **Separación núcleo / UI:** Conforme a [los límites iniciales entre núcleo y UI](contracts/README.md) y [la arquitectura inicial](architecture.md), la capa UI (`crates/ui/`) consume exclusivamente tipos Rust públicos y servicios de `crates/contracts` (a definir en `C-002`). Todo trabajo bloqueante (E/S, búsqueda, parsing, LSP, PTY, Git, IA, SSH, DAP, WASM) corre fuera del hilo gráfico y se comunica mediante canales acotados, eventos tipados y señales de cancelación.
3. **Ergonomía de baja latencia:** Priorizar legibilidad continua, jerarquía por contraste de superficies (bordes mínimos de `1 px`), foco inequívoco por teclado y presupuesto de cuadro objetivo `< 16.7 ms` en edición normal.
4. **Texto y grafemas:** El núcleo conserva posiciones canónicas; la UI mide, navega y selecciona por **grafemas** Unicode, respeta IME y evita cargar o renderizar de forma indiscriminada archivos binarios o de gran tamaño.
5. **Seguridad visible:** Ninguna acción sensible (sobrescritura ante conflicto externo, cierre con cambios sin guardar, comandos destructivos de Git, ejecución de comandos sugeridos por IA, cambios fuera del workspace, permisos de extensiones WASM) ocurre de forma silenciosa; la UI exige confirmación explícita y muestra origen y alcance.

---

## 2. Anatomía del shell y jerarquía de paneles

El shell nativo (`A-010`) organiza la ventana principal en seis regiones estructurales con orden z explícito (`base`, `chrome`, `floating`, `overlay`, `modal`):

```text
+-----------------------------------------------------------------------------------+
| Barra de título integrada (34 px): Marca | Workspace | [Local/SSH] | Layout | Win |
+----+----------------+--------------------------------------------+----------------+
| A  | Panel lateral  | Barra de pestañas (34 px)                  | Panel derecho  |
| c  | izquierdo      +--------------------------------------------+ (IA / diff)    |
| t  | (260 px def.)  | Breadcrumbs opcionales (24 px)             | (340 px def.)  |
| i  |                +--------------------------------------------+                |
| v  | Explorador /   | Gutter | Lienzo de editor virtualizado     | Conversación,  |
| i  | Búsqueda /     |        | (splits horizontales/verticales)  | contexto,      |
| t  | Git / Debug /  +--------------------------------------------+ diff y         |
| y  | Extensiones    | Panel inferior (220 px def.)               | aprobaciones   |
| 44 |                | Problemas | Salida | Terminal | Debug      |                |
+----+----------------+--------------------------------------------+----------------+
| Barra de estado (24 px): Remoto | Git | Diag | Progreso || Pos | EOL | UTF-8 | Lang|
+-----------------------------------------------------------------------------------+
```

### 2.1 Regiones del shell

| Región | Identificador | Dimensiones (dp / px lógicos) | Comportamiento y visibilidad |
| --- | --- | --- | --- |
| **Barra de título integrada** | `TitleBar` | Alto `34 px` | Muestra icono/nombre de Nexo, nombre del workspace activo, insignia de contexto (`Local` o `SSH: host` en `A-050`), botones compactos de conmutación de paneles (`Left`, `Bottom`, `Right`) y controles nativos de ventana (minimizar, maximizar/restaurar, cerrar). En pantallas o plataformas sin barra personalizada, degrada limpiamente a barra nativa + cabecera compacta. |
| **Barra de actividad** | `ActivityRail` | Ancho `44 px` | Columna vertical fija en el borde izquierdo (o derecho si se configura posición espejada). Aloja iconos `20x20 px` para vistas primarias: Explorador (`A-012`), Búsqueda (`A-021`), Git (`A-031`), Depuración (`A-051`), Extensiones WASM (`A-052`); al pie: Configuración/Temas (`A-022`). Hacer clic sobre la vista activa colapsa el panel lateral izquierdo; volver a pulsar la restaura. |
| **Panel lateral izquierdo** | `PrimarySidebar` | Defecto `260 px`, mín. `180 px`, máx. `45%` de ventana | Cabecera de `32 px` con título de vista y acciones contextuales (máximo 4 iconos). Contiene contenido virtualizado con scroll fino (`6 px` en reposo, `10 px` en hover). Colapsable a `0 px`. |
| **Área central de edición** | `EditorArea` | Flexible (`min-width: 280 px`, `min-height: 160 px`) | Soporta grupos divididos (*splits* horizontales y verticales recursivos, `A-022`). Cada grupo tiene barra de pestañas (`34 px`), barra opcional de ruta/símbolo (`24 px`), gutter y área de texto virtualizada (`A-011`, `A-020`). En estado sin archivos abiertos muestra pantalla de inicio/atajos rápidos (`A-060`). |
| **Panel inferior** | `BottomPanel` | Defecto `220 px`, mín. `120 px`, máx. `60%` de ventana | Cabecera de `32 px` con pestañas: `Problemas` (`A-032`), `Salida`, `Terminal` (`A-030` con sub-pestañas PTY), `Consola de depuración` (`A-051`), más botón de maximizar panel y cerrar. |
| **Panel lateral derecho** | `SecondarySidebar` | Defecto `340 px`, mín. `260 px`, máx. `50%` de ventana | Dedicado al panel de IA integrada (`A-040`, `A-041`): selector de proveedor, chips de contexto explícito, historial en streaming, cancelación inmediata y revisión/diff por archivo. Independiente del panel izquierdo para permitir editar código mientras se revisan propuestas. |
| **Barra de estado** | `StatusBar` | Alto `24 px` | Franja continua inferior de 2 zonas (`left`, `right`). Elementos clicables con foco por teclado y tooltip descriptivo. Zona izquierda: indicador remoto/SSH, rama Git y contadores de cambios, errores/advertencias LSP, progreso acotado con botón cancelar. Zona derecha: `Ln X, Col Y` (y conteo de selección), fin de línea (`LF` / `CRLF`), codificación (`UTF-8`), indentación (`Espacios: 4` / `Tab`), lenguaje/gramática Tree-sitter, proveedor IA activo. |

### 2.2 Anatomía interna de vistas clave

1. **Pestañas de editor (`A-012`):**
   - Alto `34 px`, ancho mín. `110 px`, máx. `220 px`, con desplazamiento horizontal y botón de menú de pestañas abiertas cuando desbordan.
   - Orden de elementos: icono de tipo de archivo (`16x16 px`), nombre del archivo (cursiva si es vista previa/no fijada), insignia derecha mutua (`●` *dirty* en reposo que cambia a `×` cerrar en hover/foco, o icono de candado/conflicto cuando corresponda).
   - El grupo de editor activo distingue su pestaña seleccionada mediante fondo elevado `bg.surface` y borde superior de acento `2 px` (`accent.primary`); en grupos inactivos usa tono atenuado (`fg.secondary`).
2. **Gutter y lienzo del editor (`A-011`, `A-020`):**
   - Gutter modular compuesto de izquierda a derecha: columna de breakpoints (`14 px` reservado si hay DAP o hover sobre línea), número de línea alineado a derecha (`tabular-nums`), control de plegado (`14 px`, chevron solo visible en líneas plegables al hover o si está plegado), barra de estado Git (`3 px` ancho: añadido/modificado/eliminado).
   - Cursor de línea bloque/barra (`2 px` ancho) con resaltado sutil de la línea activa (`editor.activeLine`), guías de indentación (`1 px`), resaltado de ocurrencias de selección y subrayados ondulados/punteados de diagnósticos (`error`, `warning`, `info`, `hint`) sin desplazar la métrica vertical de línea.
   - Scrollbars superpuestos de bajo ruido con marcas de posición para resultados de búsqueda, errores y cursor actual.
3. **Panel IA y vista diff (`A-040`, `A-041`):**
   - Cabecera con selector de proveedor, indicador de estado (`Listo`, `Transmitiendo`, `Esperando aprobación`, `Error`, `No configurado`) y botón `Cancelar` visible durante streaming o ejecución.
   - Barra de contexto explícito: lista de chips removibles con los archivos o selecciones adjuntados manualmente por el usuario (nunca adjunto automático oculto).
   - Bloques de propuesta de cambios: resumen por archivo afectado, insignia de alcance (`Dentro del workspace` / alerta bloqueante si intenta salir del workspace), diff unificado o lado a lado con botones por archivo (`Aceptar`, `Rechazar`, `Ver diff completo`) y tarjeta de permiso explícito antes de ejecutar comandos sugeridos.
4. **Superficies superpuestas (*overlays*):**
   - **Paleta de comandos y Quick Open (`A-013`, `A-022`):** Diálogo centrado superior (`top: 48 px`, ancho `min(640 px, 88vw)`, máx. 10 filas visibles virtualizadas), campo de entrada con prefijo de modo (`>` comandos, vacío archivos, `@` símbolos, `:` ir a línea), resaltado de coincidencias difusas y atajo alineado a la derecha.
   - **Autocompletado y Hover (`A-032`):** Popover anclado al cursor (`max-width: 460 px`, `max-height: 260 px`), recolocación automática arriba/abajo para no salir del viewport; autocompletado con icono de tipo de símbolo, etiqueta, detalle abreviado y panel lateral opcional de documentación.
   - **Menús contextuales (`A-012`):** Ancho `200–280 px`, separación de acciones destructivas al final con divisor, atajo a la derecha y navegación por flechas / teclas iniciales.
   - **Diálogos modales de confirmación:** Máximo `460 px` de ancho, fondo atenuado (`bg.scrim`), foco atrapado dentro del diálogo, acción destructiva o irreversible claramente etiquetada y nunca preseleccionada por defecto si conlleva pérdida de datos (p. ej. `Descartar cambios`, `Sobrescribir`, `Descartar commit/reset`).

---

## 3. Redimensionamiento, diseño responsivo y navegación por foco

### 3.1 Redimensionamiento y persistencia

- Los divisores (*splitters*) entre `PrimarySidebar`, `EditorArea`, `BottomPanel`, `SecondarySidebar` y divisiones de editor tienen área interactiva de `4 px` (centrada sobre línea visual de `1 px`). En hover o arrastre activo, la guía adopta `accent.primary` con `2 px` de grosor.
- Doble clic sobre un splitter restaura la dimensión por defecto del panel correspondiente.
- Al redimensionar la ventana:
  - El área central mantiene un mínimo de `280 px` de ancho y `160 px` de alto.
  - Si la ventana baja de `960 px` de ancho, el shell colapsa primero `SecondarySidebar` y luego `PrimarySidebar` (conservando su estado previo para restaurarlo si la ventana vuelve a ampliarse).
  - La geometría (anchos, altos, visibilidad de paneles y árbol de splits) se serializa para persistencia de sesión (`C-013`).

### 3.2 Modelo de foco y navegación por teclado

El shell define zonas discretas de foco (`FocusZone`):

1. `ActivityRail`
2. `PrimarySidebar`
3. `EditorArea` (subdividida por grupos de splits activos)
4. `BottomPanel`
5. `SecondarySidebar`
6. `StatusBar`
7. `Overlay` (paleta, autocompletado, menú contextual o modal cuando está activo)

Reglas de foco:
- **Anillo de zonas:** `F6` avanza a la siguiente zona visible; `Shift+F6` retrocede. Las zonas colapsadas se omiten.
- **Indicador de foco visible:** Todo control interactivo enfocado por teclado muestra un anillo exterior de `2 px` (`border.focus`) con separación de `1 px` cuando comparte fondo con otro acento. En el lienzo del editor, el foco se expresa mediante cursor sólido/parpadeante y borde sutil activo en la barra de pestañas del grupo.
- **Atrapamiento y retorno de foco:** Un `Overlay` o modal atrapa `Tab` / `Shift+Tab` dentro de su subárbol y, al cerrarse con `Esc` o al confirmar, restaura el foco exactamente al elemento o grupo de editor que lo invocó.
- **Navegación interna en listas y árboles:** `Up`/`Down` mueve selección, `Left`/`Right` colapsa o expande nodos en árboles, `Home`/`End` salta a extremos, `Enter` abre o activa, `Space` conmuta checkboxes o selecciones múltiples según contexto.

---

## 4. Sistema de Design Tokens

Los tokens utilizan claves semánticas independientes del tema (`nexo.<categoria>.<rol>`), listas para serializarse en archivos de tema bajo `themes/` (`A-010`, `A-022`). Ningún componente visual debe codificar colores literales fuera de la tabla de tokens.

### 4.1 Temas base oficiales

Se definen tres variantes oficiales de lanzamiento progresivo:
- **`Nexo Obsidian` (oscuro por defecto):** Superficies pizarra neutras de baja fatiga visual con acento cobalto/cian equilibrado.
- **`Nexo Daylight` (claro):** Superficies papel cálido-neutro sin blanco puro cegador (`#FFFFFF` reservado a elevaciones puntuales).
- **`Nexo High Contrast` (accesibilidad, `A-060`):** Bordes explícitos `1 px` en toda región, foco `2 px` de alto contraste y relación mínima `>= 7:1` en texto principal.

### 4.2 Tokens de color (superficies, texto, bordes e intención)

| Token semántico | `Nexo Obsidian` | `Nexo Daylight` | `Nexo High Contrast` | Uso principal |
| --- | --- | --- | --- | --- |
| `bg.canvas` | `#101318` | `#F6F7F9` | `#000000` | Fondo base del editor y lienzo principal |
| `bg.surface` | `#161A22` | `#ECEFF4` | `#0A0D12` | Paneles laterales, barra de título, pestaña activa |
| `bg.elevated` | `#1E2430` | `#FFFFFF` | `#12161F` | Popovers, autocompletado, paleta de comandos, menús |
| `bg.subtle` | `#1B202A` | `#E3E8F0` | `#0E1218` | Cabeceras de paneles, pestañas inactivas, barra de estado |
| `bg.hover` | `#252C3B` | `#DCE3EE` | `#1E2533` | Estado hover de filas, botones e iconos |
| `bg.selection` | `#233B5D` | `#CFE2FF` | `#1B4B8A` | Selección en listas, árboles y texto del editor |
| `bg.scrim` | `rgba(6, 8, 12, 0.64)` | `rgba(15, 23, 42, 0.36)` | `rgba(0, 0, 0, 0.80)` | Velo detrás de diálogos modales |
| `fg.primary` | `#E6EDF6` | `#161B22` | `#FFFFFF` | Texto principal, código base, títulos |
| `fg.secondary` | `#A7B4C7` | `#475467` | `#E2E8F0` | Etiquetas secundarias, pestañas inactivas, rutas |
| `fg.muted` | `#6F7D93` | `#667085` | `#B8C4D4` | Placeholders, números de línea inactivos, metadatos |
| `fg.inverse` | `#0D1117` | `#FFFFFF` | `#000000` | Texto sobre botones primarios rellenos |
| `border.subtle` | `#242B38` | `#D5DCE6` | `#6B7A90` | Separadores entre paneles y tarjetas |
| `border.strong` | `#364154` | `#B8C4D4` | `#CBD5E1` | Bordes de entradas de texto y diálogos |
| `border.focus` | `#58A6FF` | `#0969DA` | `#FFD43B` | Anillo de foco visible por teclado (`2 px`) |
| `accent.primary` | `#4C9AFF` | `#0B66E4` | `#66B2FF` | Acción primaria, indicador activo, barra de splitter |
| `accent.primaryHover` | `#6EB0FF` | `#0854C0` | `#8CC7FF` | Hover de acción primaria |
| `status.info` | `#56B6F7` | `#0273B5` | `#66D9FF` | Diagnósticos info, estado sincronizando/LSP |
| `status.success` | `#3FB950` | `#1A7F37` | `#56E368` | Confirmaciones, pruebas pasadas, conexión SSH activa |
| `status.warning` | `#E3B341` | `#9A6700` | `#FFD43B` | Advertencias, estado *dirty* destacado, permiso requerido |
| `status.danger` | `#F85149` | `#CF222E` | `#FF6B6B` | Errores de compilación/LSP, acción destructiva, bloqueo |
| `diff.addedBg` | `rgba(63, 185, 80, 0.16)` | `rgba(26, 127, 55, 0.12)` | `rgba(86, 227, 104, 0.24)` | Líneas añadidas en vista diff |
| `diff.removedBg` | `rgba(248, 81, 73, 0.16)` | `rgba(207, 34, 46, 0.12)` | `rgba(255, 107, 107, 0.24)` | Líneas eliminadas en vista diff |
| `diff.modifiedGutter` | `#4C9AFF` | `#0B66E4` | `#66B2FF` | Indicador de línea modificada en gutter |

### 4.3 Tokens de sintaxis (Tree-sitter `A-020`)

| Token de sintaxis | `Nexo Obsidian` | `Nexo Daylight` | `Nexo High Contrast` | Alcance |
| --- | --- | --- | --- | --- |
| `syntax.keyword` | `#C792EA` | `#8250DF` | `#E0B0FF` | Palabras clave de control y declaración |
| `syntax.type` | `#4EC9B0` | `#0E7490` | `#64F0D0` | Tipos, structs, traits, interfaces |
| `syntax.function` | `#79C0FF` | `#0969DA` | `#8CD1FF` | Definiciones y llamadas a función/método |
| `syntax.string` | `#A5D6A7` | `#116329` | `#98F59C` | Cadenas literales y escapes |
| `syntax.number` | `#F2A365` | `#953800` | `#FFB870` | Números, booleanos y literales primitivos |
| `syntax.constant` | `#FF9E80` | `#B3391E` | `#FFB099` | Constantes y variantes enum |
| `syntax.variable` | `#E6EDF6` | `#161B22` | `#FFFFFF` | Identificadores y parámetros |
| `syntax.operator` | `#89DDFF` | `#0550AE` | `#A6E8FF` | Operadores lógicos y aritméticos |
| `syntax.comment` | `#7D8B9F` | `#57606A` | `#A9B7C6` | Comentarios y docstrings (cursiva opcional) |
| `syntax.punctuation` | `#9AA7B8` | `#475467` | `#D0D8E2` | Delimitadores, llaves, comas |

### 4.4 Tipografía, espaciado, radios y movimiento

- **Tipografía UI:** Pila nativa del sistema (`Segoe UI` / `Inter` en Windows, `SF Pro Text` / sistema en macOS, `Inter` / `Noto Sans` / `sans-serif` en Linux).
  - `font.ui.xs`: `11 px` / alto de línea `16 px` (insignias, barra de estado).
  - `font.ui.sm`: `12 px` / alto de línea `18 px` (árboles, pestañas, etiquetas).
  - `font.ui.md`: `13 px` / alto de línea `20 px` (paleta, diálogos, cuerpo de IA).
  - `font.ui.lg`: `15 px` / alto de línea `22 px` (títulos de diálogo/onboarding).
- **Tipografía de editor y terminal:** Pila monoespaciada con métricas tabulares (`JetBrains Mono`, `Cascadia Mono`, `Consolas`, `monospace`) y respaldo Unicode para glifos no latinos; tamaño por defecto `14 px`, alto de línea `1.45` (`20 px` redondeado a rejilla de píxeles), configurable entre `10 px` y `32 px`.
- **Escala de espaciado:** Base `4 px`: `space.1 = 4 px`, `space.2 = 8 px`, `space.3 = 12 px`, `space.4 = 16 px`, `space.5 = 24 px`, `space.6 = 32 px`.
- **Radios de borde:** `radius.none = 0 px` (paneles estructurales y splitters), `radius.sm = 4 px` (botones, chips, ítems de menú/árbol), `radius.md = 6 px` (entradas de texto, tarjetas de IA), `radius.lg = 8 px` (paleta de comandos, modales y popovers).
- **Elevación:** `elevation.0` (plano sin sombra en paneles acoplados), `elevation.1` (`0 4px 12px` en autocompletado y menús), `elevation.2` (`0 12px 32px` en paleta y diálogos modales).
- **Movimiento:** Transiciones breves únicamente para feedback visual (`motion.fast = 90 ms` hover/foco, `motion.panel = 140 ms` apertura/cierre de overlays). Respeta la preferencia del sistema de movimiento reducido (`motion = 0 ms`). Nunca animar la escritura ni el desplazamiento de cursor.

---

## 5. Mapa de teclado y atajos

Se usa **`Primary`** para representar `Ctrl` en Windows/Linux y `Cmd` en macOS, evitando conflictos con atajos reservados del sistema operativo.

| Categoría | Acción | Atajo por defecto | Notas de comportamiento |
| --- | --- | --- | --- |
| **Shell y foco** | Paleta de comandos | `Primary+Shift+P` / `F1` | Abre `Overlay` en modo comando (`>`) |
| **Shell y foco** | Quick Open (ir a archivo) | `Primary+P` | Abre `Overlay` con filtro difuso |
| **Shell y foco** | Conmutar panel lateral izquierdo | `Primary+B` | Colapsa/restaura `PrimarySidebar` |
| **Shell y foco** | Conmutar panel inferior | `Primary+J` | Colapsa/restaura `BottomPanel` |
| **Shell y foco** | Conmutar panel derecho (IA) | `Primary+Alt+B` | Colapsa/restaura `SecondarySidebar` |
| **Shell y foco** | Siguiente / anterior zona de foco | `F6` / `Shift+F6` | Recorre zonas visibles del shell |
| **Archivo y pestañas** | Nuevo archivo | `Primary+N` | Abre pestaña sin título en grupo activo |
| **Archivo y pestañas** | Abrir archivo / carpeta | `Primary+O` / `Primary+K Primary+O` | Diálogo nativo del SO |
| **Archivo y pestañas** | Guardar / Guardar todo | `Primary+S` / `Primary+K S` | Verifica conflictos externos (`C-012`) |
| **Archivo y pestañas** | Cerrar pestaña | `Primary+W` | Pide confirmación si está *dirty* |
| **Archivo y pestañas** | Cambiar pestaña reciente | `Ctrl+Tab` / `Ctrl+Shift+Tab` | Lista MRU dentro del grupo activo |
| **Edición (`A-011`)** | Deshacer / Rehacer | `Primary+Z` / `Primary+Shift+Z` | En Windows también `Ctrl+Y` |
| **Edición (`A-011`)** | Cortar / Copiar / Pegar | `Primary+X` / `Primary+C` / `Primary+V` | Sin selección aplica a línea completa (configurable) |
| **Edición (`A-011`)** | Ir a línea:columna | `Ctrl+G` | Abre paleta en modo `:` |
| **Edición (`A-011`)** | Plegar / desplegar bloque (`A-020`) | `Primary+Shift+[` / `Primary+Shift+]` | Basado en rangos Tree-sitter/LSP |
| **Búsqueda y splits** | Buscar / Reemplazar en archivo | `Primary+F` / `Primary+H` | Barra flotante en esquina superior derecha del grupo |
| **Búsqueda y splits** | Buscar en workspace | `Primary+Shift+F` | Enfoca vista Búsqueda en `PrimarySidebar` |
| **Búsqueda y splits** | Dividir editor derecha / abajo | `Primary+\` / `Primary+K Primary+\` | Crea nuevo grupo split (`A-022`) |
| **Búsqueda y splits** | Enfocar grupo de editor 1..3 | `Primary+1` / `Primary+2` / `Primary+3` | Cambia foco directo entre splits |
| **Desarrollo e IA** | Abrir/enfocar Terminal | `` Ctrl+` `` | Crea sesión PTY si no existe (`A-030`) |
| **Desarrollo e IA** | Ir a definición / Hover (`A-032`) | `F12` / `Primary+K Primary+I` | Solicitud LSP cancelable |
| **Desarrollo e IA** | Abrir vista Problemas | `Primary+Shift+M` | Enfoca pestaña `Problemas` |
| **Desarrollo e IA** | Enfocar entrada de chat IA (`A-040`) | `Primary+L` | Abre `SecondarySidebar` y enfoca prompt |
| **Universal** | Cancelar operación / cerrar overlay | `Esc` | Cierra overlay superior, limpia selección secundaria o cancela tarea activa |
| **Zoom y DPI** | Acercar / Alejar / Restablecer zoom | `Primary+=` / `Primary+-` / `Primary+0` | Escala texto del editor o UI según foco |

---

## 6. Catálogo de estados visuales y de interacción

### 6.1 Estados de controles interactivos

Todo botón, fila, pestaña o entrada debe implementar de forma distinguible estos ocho estados:

| Estado | Tratamiento visual obligatorio |
| --- | --- |
| `default` | Superficie base del contenedor, texto `fg.primary` o `fg.secondary`. |
| `hover` | Fondo `bg.hover` en `90 ms`, sin desplazamiento de layout (`0 px` shift). |
| `active` | Oscurecimiento/aclaramiento sutil (`accent.primaryHover` en primarios) mientras se pulsa. |
| `focus-visible` | Anillo exterior `2 px solid border.focus` visible solo al navegar por teclado o al enfocar entrada. |
| `selected` | Fondo `bg.selection`; en listas activas añade barra lateral izquierda `2 px` (`accent.primary`). |
| `disabled` | Opacidad del contenido `0.45`, cursor por defecto, excluido de activación por teclado (mantiene tooltip explicativo si procede). |
| `loading / streaming` | Indicador compacto inline (barra indeterminada `2 px` o pulso discreto en borde superior de tarjeta) y acción `Cancelar` accesible. |
| `error` | Borde `status.danger`, icono de alerta y mensaje accionable contiguo sin truncamiento silencioso. |

### 6.2 Estados de documento y pestaña

- **Limpio:** Nombre normal, botón cerrar visible en hover.
- **Modificado (*dirty*):** Indicador circular `●` (`8 px`, `status.warning` o `fg.primary`) en la pestaña y en árbol de archivos abiertos; exige confirmación al cerrar (`Guardar`, `No guardar`, `Cancelar`).
- **Conflicto externo en disco (`C-012` / `A-012`):** Banner superior no modal dentro del grupo de editor (`El archivo cambió en disco`) con acciones explícitas `Recargar desde disco`, `Comparar cambios` y `Conservar versión del editor`. Nunca sobrescribe silenciosamente.
- **Solo lectura:** Candado en pestaña y barra de estado; bloquea edición directa indicando motivo.
- **Archivo grande (`>= umbral definido en contratos`):** Banner informativo superior indicando modo optimizado (sin parsing pesado ni minimapa completo) para garantizar fluidez.
- **Archivo binario:** Vista sustitutiva segura con tamaño en bytes y metadatos; no intenta renderizar bytes crudos como texto editable.

### 6.3 Estados del shell y servicios asíncronos

- **Workspace vacío / Onboarding (`A-060`):** Pantalla limpia en `EditorArea` con identidad Nexo, acciones primarias (`Abrir carpeta`, `Abrir archivo`, `Conectar por SSH`), lista de recientes (máx. 5) y resumen de 4 atajos esenciales.
- **Modo remoto SSH (`A-050`):** Insignia distintiva en barra de título y extremo izquierdo de barra de estado (`SSH: usuario@host`) usando color de acento/estado diferenciado (`status.info` conectado, `status.warning` reconectando, `status.danger` desconectado o fallo de host key). Ante verificación de *host key*, diálogo modal explícito con huella completa y nunca omisión automática.
- **Operaciones en curso (LSP, búsqueda global, Git, PTY, IA, DAP, WASM):**
  - `idle`: sin ruido visual.
  - `initializing / busy`: indicador compacto en `StatusBar` o cabecera de vista + botón `Cancelar`.
  - `awaiting-approval`: tarjeta destacada con borde `status.warning` para aprobación de cambios propuestos por IA, ejecución de comandos o concesión de permisos a extensión WASM (`A-041`, `A-052`).
  - `cancelled`: confirmación breve en línea (`Operación cancelada`) y restauración limpia del estado previo.
  - `error / degraded`: mensaje claro con detalle técnico colapsable y acción de reintento; una falla de un servicio (ej. LSP o proveedor IA) nunca congela la edición ni bloquea el shell.

---

## 7. Iconografía original, DPI y accesibilidad

### 7.1 Sistema de iconos (`assets/`)

- **Licencia y autoría:** Todos los iconos en `assets/` serán originales del proyecto en formato SVG limpio, monocromo, parametrizados mediante `currentColor` para heredar el token del tema activo.
- **Métricas:**
  - `16x16 px` (`viewBox="0 0 16 16"`): archivos, carpetas, acciones de cabecera, diagnósticos, estados Git, controles de depuración. Trazo uniforme `1.5 px`, extremos redondeados (`round`), margen interno mínimo `1.5 px`.
  - `20x20 px` (`viewBox="0 0 20 20"`): `ActivityRail` y logotipo simplificado en `TitleBar`. Trazo uniforme `1.5 px` o `1.75 px` alineado a medios píxeles cuando aplique.

### 7.2 Escalado DPI y multiplataforma

- Todas las medidas de layout están expresadas en píxeles lógicos (`dp`) multiplicables por el factor de escala del monitor (`1.0`, `1.25`, `1.5`, `1.75`, `2.0`, `2.5`).
- Los grosores de divisores y bordes de `1 px` lógico se ajustan a píxeles físicos enteros (`round(1 * scale).max(1)`) para evitar desenfoque en Windows con escalado fraccional (`125%`, `150%`).
- Al mover la ventana entre monitores con distinto DPI (`WM_DPICHANGED` en Windows), el shell recalcula métricas tipográficas y tamaños mínimos sin desbordar la pantalla destino.

### 7.3 Requisitos de accesibilidad (`A-060`)

- **Contraste:** Mínimo `4.5:1` para texto normal (`fg.primary`, `fg.secondary` sobre `bg.canvas` y `bg.surface`) y `3:1` para iconos funcionales, bordes de control y anillos de foco (`border.focus`).
- **Accesibilidad programática:** Cada región, botón, pestaña, árbol y alerta debe exponer nombre accesible, rol semántico y estado (`expanded`, `selected`, `checked`, `disabled`, `busy`) a la plataforma nativa cuando el framework seleccionado lo soporte; documentar cualquier brecha del framework durante `A-002`.
- **Operabilidad 100% teclado:** Ninguna funcionalidad del flujo MVP ni profesional puede depender exclusivamente de hover o doble clic del ratón.

---

## 8. Trazabilidad con contratos y tareas siguientes

| Área de esta especificación | Contratos esperados de `C-002` | Tareas de Antigravity consumidoras |
| --- | --- | --- |
| Ventana, texto, DPI, GPU y tema base | Tipos base de `Document`, `Command`, `Event` | `A-002`, `C-003` |
| Anatomía del shell, splitters, `FocusZone` y tokens | Contratos de comandos, eventos y configuración | `A-010`, `A-022` |
| Lienzo virtualizado, grafemas, IME, gutter y resaltado | `Document`, `Edit`, `Position`, métricas/rangos | `A-011`, `A-020` |
| Pestañas, explorador, conflicto externo y sesión | `Workspace`, eventos de archivo y persistencia | `A-012`, `A-013` |
| Búsqueda, reemplazo, terminal PTY, Git, LSP | Servicios asíncronos, streaming, cancelación | `A-021`, `A-030`, `A-031`, `A-032` |
| Panel IA, chips de contexto y aprobación diff | `AgentProvider`, propuestas diff y permisos | `A-040`, `A-041` |
| SSH remoto, DAP, extensiones WASM, accesibilidad/DPI | Contratos de remoto, debug y capacidades WASM | `A-050`, `A-051`, `A-052`, `A-060` |
