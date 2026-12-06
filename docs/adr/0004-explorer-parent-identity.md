# Identidad del padre en las mutaciones del explorador

La preparación de Rename y Remove conserva el path exacto, el tipo, el stamp del origen y la identidad del padre. El volumen y el ID de archivo identifican el objeto. El nombre exacto en su padre identifica la entrada. Un enlace duro puede compartir el stamp con una entrada en otro directorio.

`WorkspaceFiles::inspect_anchored_explorer_entry` obtiene el stamp y la identidad del padre con los directorios abiertos. Para Create, `inspect_explorer_parent` prepara únicamente el padre, incluida la raíz. `mutate_anchored_explorer_entry` vuelve a anclar cada componente y compara su spelling exacto. Compara la identidad del mismo handle de directorio que recibe la operación nativa. Para Rename y Remove, comprueba también el nombre, tipo y stamp sobre el mismo handle de origen que mueve la entrada. Los handles de los ancestros permanecen abiertos sin compartir borrado durante la comprobación y la mutación. Create conserva `FILE_CREATE` y los movimientos conservan la prohibición de reemplazo.

## Coordinación con A-022-S01

Codex y Antigravity deben acordar el transporte antes de editar las rutas compartidas. Propuesta mínima para Rename y Remove: añadir la identidad nativa del padre al objetivo preparado, conservarla en la UI y devolverla intacta al mutar. Para Create, el worker prepara la carpeta seleccionada y conserva su identidad hasta llamar a la mutación. Para creaciones anidadas, el worker prepara cada padre efectivo antes de crear dentro de él y conserva la reconciliación de resultados parciales.

El puente de escritorio debe invocar la vía anclada en todos los casos. Un chequeo de rutas por enumeración sirve como aviso temprano, pero la autorización final pertenece a la operación con handles. No realizar estas consultas en el hilo gráfico. Presentar `Conflict` como cambio externo de la entrada o del directorio y pedir que se actualice el explorador. Conservar la protección de documentos abiertos y realizar la corrección de renombrado de solo mayúsculas y minúsculas en la UI bajo A-022-S01.

La API anterior sigue disponible durante la coordinación para que la entrega congelada conserve su contrato. La activación en el puente de escritorio y las pruebas de ambas partes son requisitos del cierre.
