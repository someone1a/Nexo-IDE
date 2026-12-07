# Identidad del padre en las mutaciones del explorador

La preparación de Rename y Remove conserva el path exacto, el tipo, el stamp del origen y la identidad del padre. El volumen y el ID de archivo identifican el objeto. El nombre exacto en su padre identifica la entrada. Un enlace duro puede compartir el stamp con una entrada en otro directorio.

`WorkspaceFiles::inspect_anchored_explorer_entry` obtiene el stamp y la identidad del padre con los directorios abiertos. Para Create, `inspect_explorer_parent` prepara únicamente el padre, incluida la raíz. `mutate_anchored_explorer_entry` vuelve a anclar cada componente y compara su spelling exacto. Compara la identidad del mismo handle de directorio que recibe la operación nativa. Para Rename y Remove, comprueba también el nombre, tipo y stamp sobre el mismo handle de origen que mueve la entrada. Los handles de los ancestros permanecen abiertos sin compartir borrado durante la comprobación y la mutación. Create conserva `FILE_CREATE` y los movimientos conservan la prohibición de reemplazo.

## Coordinación con A-022-S01

Rename y Remove transportan la identidad nativa del padre en `ExplorerTarget::parent_identity`. Antes de abrir un diálogo de Create, el worker inspecciona el padre seleccionado, incluida la raíz. El diálogo conserva esa identidad hasta la confirmación y el puente la pasa intacta a la mutación.

En una creación anidada, un directorio intermedio existente se reutiliza únicamente cuando la inspección anclada confirma que su padre coincide con la identidad esperada. Para un directorio nuevo, la identidad se obtiene del handle devuelto por la creación exclusiva. El siguiente paso revalida esa identidad. Si un directorio fue creado y no pudo obtenerse su identidad, el lote informa el resultado parcial y se detiene antes de crear descendientes.

El puente usa la vía anclada para las tres operaciones. La UI puede rechazar una observación obsoleta en el worker antes de mutar. La autorización final pertenece a la operación con handles. Las comprobaciones de apertura y guardado mantienen su alcance anterior. La prueba del puente sustituye el padre tras preparar un objetivo y comprueba conflictos con un stamp de origen idéntico.
