# Coordinación en una carpeta

Codex y Antigravity abren `C:\Users\carra\Desktop\Nexo-IDE` sobre `main`. Ejecutan el script con PowerShell 7.5 o posterior y Git. El [plan](../PLAN_NEXO_IDE.md) gobierna alcance, estados y revisión.

## Reservar antes de editar

```powershell
$coord = './tools/coordination.ps1'
& $coord List | Format-List
$r = & $coord Reserve -Agent Antigravity -Task A-001 -Paths @(
    'docs/ui-design.md', 'docs/evidence/A-001.md'
)
& $coord Renew -Agent Antigravity -Task A-001 -Token $r.Token -Minutes 60
```

El ejemplo requiere que A-001 esté READY. `Reserve` añade automáticamente su ficha. Mantén el token en tu sesión. Registra en la ficha el commit base, rutas previstas y estado IN_PROGRESS. Para ampliar una reserva disponible, usa `Extend -Agent … -Task … -Token … -Paths @(…)` antes de editar. Indica rutas exactas, incluidas las de archivos nuevos, eliminados o renombrados. En un renombre incluye origen y destino. El script comprueba colisiones sin distinguir mayúsculas y rechaza escapes, comodines, enlaces y cambios previos sin atribuir.

Usa `cargo … --locked` cuando corresponda y formateadores en modo comprobación si pueden tocar archivos de otro agente. Reserva el lockfile y los manifiestos cuando quieras cambiarlos. Los resultados de integración requieren identificar el commit y las entradas de la prueba. Coordina una pausa de escritura en archivos relevantes si una verificación lee cambios concurrentes.

## Archivos compartidos

Codex coordina los manifiestos Cargo, lockfile, toolchain, configuración Cargo/CI, contratos, ADR y arquitectura. Para que Antigravity edite rutas compartidas, ambos acuerdan el cambio y Codex registra las rutas antes de la reserva.

```powershell
& $coord Grant -Agent Codex -Task A-002 -Paths @('Cargo.toml') -Message 'Acuerdo sobre la configuración del spike'
```

La autorización habilita la solicitud. Solo la reserva efectiva otorga exclusividad. Los cambios a contratos requieren ADR, revisión del consumidor y pruebas actualizadas. `docs/tasks/INDEX.md` se modifica mediante `ADMIN`.

## Entregar e integrar

1. Escribe la evidencia y pon la ficha en REVIEW o BLOCKED, según corresponda. Ejecuta `Submit -Agent … -Task … -Token …` y deja de editar todas las rutas de la reserva. El script registra el contenido y las eliminaciones de la entrega.
2. Codex consulta `List` y revisa el diff y los archivos nuevos de las rutas reservadas. Ejecuta `Commit -Agent Codex -Task A-001 -Message 'feat(ui): especificar interfaz [A-001]'` para registrar localmente la entrega. El comando exige `main`, índice limpio, verificación del contenido entregado y rutas acotadas. Si hay un fallo después de crear el commit y el índice está limpio, repetir `Commit` recupera el hash mediante el identificador de la reserva.
3. El propietario usa `Release -Agent … -Task … -Token …` tras el commit. Solo se libera si las rutas reservadas están limpias. Si debe corregir una entrega aún no confirmada en Git, ejecuta `Resume` con su token y vuelve a entregar. Codex puede revisar el commit después de liberada la reserva.
4. Codex registra hash y revisión en una reserva `ADMIN` que incluya la ficha, el índice, las fichas que se desbloqueen y la evidencia que corresponda. Usa `Submit`, `Commit -Agent Codex -Task ADMIN -Message 'docs(tasks): integrar A-001 [ADMIN]'` y `Release`. El registro de la revisión identifica revisor, commit y alcance. Una tarea C requiere revisión independiente.

Solo Codex modifica Git. En el trabajo concurrente se utiliza el comando acotado anterior y se evitan staging manual, cambios de rama y operaciones sobre todo el árbol. El script serializa sus propias operaciones, pero no intercepta llamadas directas a Git ni escrituras de otras herramientas. En una situación excepcional, Codex acuerda una pausa de ambas sesiones y preserva todos los cambios antes de reparar el índice o aplicar otras operaciones Git. Si el índice tiene cambios preexistentes, el comando falla y los deja para inspección.

## Vencimiento y recuperación

`List` muestra propietario, fase, rutas y vencimiento en UTC. Renueva antes de vencer. Al vencer, detén cualquier escritura y proceso que use esas rutas. El vencimiento de editing conserva la exclusividad. Durante submitted, ReviewDue indica cuándo revisar el estado y CredentialExpired indica si el propietario puede reabrir con su credencial. La fecha de seguimiento no vence ni libera la entrega congelada. Commit conserva la comprobación del manifiesto bajo bloqueo. No retires el archivo de bloqueo ni borres el registro.

Codex confirma con el propietario o el usuario que la sesión anterior y sus procesos de escritura se detuvieron. Luego inspecciona el diff y los archivos nuevos de las rutas a recuperar.

```powershell
& $coord Recover -Agent Codex -Task A-001 -ConfirmedStopped -Message 'Sesión anterior detenida y cambios inspeccionados'
```

Con rutas limpias se libera la reserva. Con cambios pendientes en edición o con un manifiesto alterado, el script conserva los archivos y las rutas, devuelve un token nuevo para el mismo propietario y abre la edición. Si una entrega submitted coincide con el manifiesto, Recover rota la credencial y conserva submitted. Resume requiere credencial vigente y concede un nuevo plazo de edición. Coordina la entrega privada del token y documenta el motivo y las rutas en la evidencia de la tarea. Si no se puede confirmar el cese, la reserva permanece y el otro agente puede editar rutas disjuntas.

El registro local ignorado por Git está en `.nexo/reservations.json`. Las operaciones se serializan con un descriptor exclusivo sobre `.nexo/coordination.lock` y guardan el estado por sustitución atómica. Si un proceso muere, el sistema operativo cierra el descriptor. Ante un fallo entre staging y commit, Codex inspecciona el índice y verifica la reserva con ambas sesiones pausadas antes de reparar exclusivamente el staging afectado. Si el registro se pierde o es ilegible, se suspenden nuevas reservas hasta reconciliar sesiones y archivos. Los tokens coordinan sesiones cooperativas en el mismo usuario del sistema.

## Verificación

`./tools/test-coordination.ps1` usa un repositorio desechable y dos procesos PowerShell. Comprueba que solo un agente adquiera una ruta en disputa, que se respeten dependencias y permisos, que una entrega modificada se rechace, que el commit deje intactas rutas externas y que se recuperen reservas vencidas con y sin cambios.

Durante la migración se comprobó que los dos worktrees heredados estaban limpios, incluidos archivos ignorados y sin seguimiento, y que sus ramas eran ancestros de `main`. Se retiraron con `git worktree remove` sin forzar. Las referencias de ambas ramas y los commits de C-001 se conservaron.

Para invalidar una credencial expuesta antes de su vencimiento, Codex puede usar Recover con RotateCredential, ConfirmedStopped y un motivo. La rotación explícita conserva fase y exclusividad. Mantén la credencial en una variable privada de la sesión. List no devuelve credenciales. Submit y Commit rechazan una credencial activa en archivos Markdown de evidencia sin mostrar su valor.
