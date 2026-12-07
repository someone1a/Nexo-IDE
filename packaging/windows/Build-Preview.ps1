[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{64}$')][string]$ExpectedSha256,
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{40}$')][string]$SourceCommit,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$Dumpbin = 'dumpbin.exe',
    [string]$Iscc,
    [string[]]$RuntimeDll = @(),
    [switch]$InspectOnly
)

$ErrorActionPreference = 'Stop'
$candidatePath = (Resolve-Path -LiteralPath $Candidate).Path
if ((Get-FileHash -LiteralPath $candidatePath).Hash -ne $ExpectedSha256) {
    throw 'El ejecutable no coincide con el SHA-256 aprobado.'
}

function Get-PeIdentity([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $reader = [IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw "Sin cabecera MZ: $Path" }
        $stream.Position = 0x3C
        $offset = $reader.ReadUInt32()
        if ($offset + 94 -gt $stream.Length) { throw "Cabecera PE truncada: $Path" }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Sin cabecera PE: $Path" }
        $machine = $reader.ReadUInt16()
        $stream.Position = $offset + 24
        $magic = $reader.ReadUInt16()
        $stream.Position = $offset + 92
        [pscustomobject]@{ Machine = $machine; Magic = $magic; Subsystem = $reader.ReadUInt16() }
    } finally {
        $stream.Dispose()
    }
}

$pe = Get-PeIdentity $candidatePath
if ($pe.Machine -ne 0x8664 -or $pe.Magic -ne 0x20B) { throw 'Se requiere PE32+ de Windows x64.' }
$version = (Get-Item -LiteralPath $candidatePath).VersionInfo
if (!$InspectOnly) {
    if ($pe.Subsystem -ne 2 -or $version.ProductName -ne 'Nexo IDE Developer Preview' -or
        $version.ProductVersion -ne '0.1.0') {
        throw 'El candidato debe tener subsistema Windows GUI y metadatos de Developer Preview 0.1.0.'
    }
    if (!$Iscc) { throw 'Indica la ruta al ISCC.exe autorizado.' }
    $Iscc = (Resolve-Path -LiteralPath $Iscc).Path
}
$Dumpbin = (Get-Command $Dumpbin -CommandType Application).Source
if (Test-Path -LiteralPath $OutputDirectory) { throw 'Usa un directorio de salida nuevo.' }
$out = (New-Item -ItemType Directory -Path $OutputDirectory).FullName
$inventory = Join-Path $out 'nexo-app.dll-inventory.txt'
& $Dumpbin /headers /dependents /imports $candidatePath | Set-Content -LiteralPath $inventory
if ($LASTEXITCODE -ne 0) { throw 'Falló el inventario DLL del ejecutable.' }

$metadata = [ordered]@{
    Channel = 'Developer Preview 0.1.0'
    InspectionOnly = $InspectOnly.IsPresent
    SourceCommit = $SourceCommit
    CandidateSha256 = $ExpectedSha256.ToUpperInvariant()
    Architecture = 'Windows x64'
    Subsystem = $pe.Subsystem
    ProductName = $version.ProductName
    ProductVersion = $version.ProductVersion
}
if ($InspectOnly) {
    $metadata | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'build-metadata.json')
    return
}

$payload = (New-Item -ItemType Directory -Path (Join-Path $out 'payload')).FullName
$runtime = (New-Item -ItemType Directory -Path (Join-Path $payload 'runtime')).FullName
$exe = Join-Path $payload 'nexo-app.exe'
Copy-Item -LiteralPath $candidatePath -Destination $exe
if ((Get-FileHash -LiteralPath $exe).Hash -ne $ExpectedSha256) {
    throw 'El ejecutable cambió durante la copia.'
}
$icon = Join-Path $PSScriptRoot '../../assets/icons/nexo-preview.ico'
if ((Get-FileHash -LiteralPath $icon).Hash -ne '1C5AA1921BD975EE2BB1CA30A3757F56DFA84D0113203F2C13E907E9BA9CD3F8') {
    throw 'El icono oficial no coincide con el artefacto aprobado.'
}
Copy-Item -LiteralPath $icon -Destination $payload
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'LEEME.txt') -Destination $payload

foreach ($dll in $RuntimeDll) {
    $item = Get-Item -LiteralPath $dll
    if ($item.PSIsContainer -or $item.Extension -ne '.dll' -or
        (Get-PeIdentity $item.FullName).Machine -ne 0x8664) {
        throw "Se requiere una DLL redistribuible x64: $dll"
    }
    $destination = Join-Path $runtime $item.Name
    if (Test-Path -LiteralPath $destination) { throw "DLL duplicada: $($item.Name)" }
    Copy-Item -LiteralPath $item.FullName -Destination $destination
    & $Dumpbin /headers /dependents /imports $destination |
        Set-Content -LiteralPath (Join-Path $out "$($item.Name).inventory.txt")
    if ($LASTEXITCODE -ne 0) { throw "Falló el inventario DLL de $($item.Name)." }
}

$definition = Join-Path $PSScriptRoot 'Nexo-Developer-Preview.iss'
& $Iscc "/DPayloadDir=$payload" "/DPackageDir=$out" $definition |
    Tee-Object -FilePath (Join-Path $out 'compiler.log')
if ($LASTEXITCODE -ne 0) { throw 'Falló ISCC.' }
$stem = 'Nexo-IDE-0.1.0-Developer-Preview'
$setup = Join-Path $out "$stem-Setup-x64.exe"
$zip = Join-Path $out "$stem-Portable-x64.zip"
$files = @(Get-ChildItem -LiteralPath $payload -File) + @(Get-ChildItem -LiteralPath $runtime -File)
Compress-Archive -LiteralPath $files.FullName -DestinationPath $zip
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    foreach ($file in $files) {
        $entry = $archive.GetEntry($file.Name)
        if (!$entry) { throw "Falta en el ZIP: $($file.Name)" }
        $stream = $entry.Open()
        try {
            if ((Get-FileHash -InputStream $stream).Hash -ne (Get-FileHash -LiteralPath $file.FullName).Hash) {
                throw "El ZIP contiene una copia distinta: $($file.Name)"
            }
        } finally { $stream.Dispose() }
    }
} finally { $archive.Dispose() }

$files.FullName + @($setup, $zip) | Get-FileHash | ForEach-Object {
    "$($_.Hash)  $([IO.Path]::GetFileName($_.Path))"
} | Set-Content -LiteralPath (Join-Path $out 'SHA256SUMS.txt')
$metadata | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'build-metadata.json')
