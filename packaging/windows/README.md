# Empaquetado privado de Developer Preview 0.1.0

El empaquetado se ejecuta en PowerShell con Windows SDK, Visual Studio Developer PowerShell y un Inno Setup autorizado para el uso previsto. Las herramientas de desarrollo se usan en el equipo de compilación. El usuario del editor solo recibe el instalador o el ZIP.

## Preparar el candidato

1. Esperar el ensamblaje aprobado de [Developer Preview](../../docs/tasks/DEVELOPER_PREVIEW_010.md). Coordinar el turno de compilación y reutilizar `target`. Registrar commit, toolchain y SHA-256 del ejecutable.
2. Desde Developer PowerShell x64 ejecutar `cargo build --release --locked --offline -p nexo-app --features desktop`. El script de Cargo usa `rc.exe` desde `PATH` o la ruta `RC`, añade el icono oficial y los metadatos PE. La compilación normal de desarrollo conserva la consola.
3. Revisar los imports con `dumpbin /headers /dependents /imports`. `Build-Preview.ps1 -InspectOnly` también inventaría una referencia sin generar instalador ni ZIP. Resolver explícitamente `VCRUNTIME140.dll`, `icuuc.dll` y los imports transitivos u opcionales observados en Windows limpio. Pasar `-RuntimeDll` solo para DLL x64 con origen, versión, hash, aviso de licencia y derecho de redistribución comprobados. Registrar esos datos en la evidencia del candidato. Evitar copiar DLL del sistema de compilación.
4. Con el candidato aprobado, ejecutar:

       .\packaging\windows\Build-Preview.ps1 -Candidate .\target\release\nexo-app.exe -ExpectedSha256 $sha256 -SourceCommit $commit -Iscc $compiler -OutputDirectory $salidaPrivada

El script exige un directorio de salida nuevo. Comprueba hash, arquitectura, subsistema GUI y metadatos. Alimenta el instalador y el ZIP desde una única copia y coteja cada entrada portable. Conserva el inventario, el log de ISCC y los hashes localmente.

## Gate en Windows limpio

- Usar un Windows x64 limpio con usuario estándar, sin Rust, Cargo, Visual Studio, Node.js, Python ni Git. Crear un snapshot inicial. Confirmar que ambas variantes arrancan sin errores del cargador, incluso sin las DLL que estén disponibles solo en el host de desarrollo.
- Instalar por usuario sin elevación, con el acceso directo del Escritorio activado y desactivado. Probar Menú Inicio, icono, desinstalador y ausencia de consolas visibles. El AppId de Developer Preview es estable e independiente del prototipo MVP. Esta preparación conserva el PATH del usuario y evita auxiliares de shell.
- Abrir la versión instalada y luego la portable por doble clic. Confirmar ausencia de consolas, documento de prueba, edición, guardado, reapertura y recorrido de la [guía privada](../../docs/testing/DEVELOPER_PREVIEW_010_TESTERS.md). Verificar diagnósticos locales y un fallo controlado de arranque con un argumento no reconocido.
- Desinstalar como usuario estándar y verificar que desaparezcan archivos administrados, accesos directos y la entrada del desinstalador. Actualizar y reinstalar con el mismo AppId, conservando sesiones, preferencias, diagnósticos y proyectos. Confirmar acceso a esos datos desde los dos formatos.
- Registrar edición/build de Windows, cuenta, SHA-256, firma, DLL resueltas, resultado por paso y limitaciones. La validación Win32 del ICO o del recurso aislado no acredita por sí sola el gate del IDE.
