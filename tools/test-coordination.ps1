#requires -Version 7.5
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$fixture = Join-Path ([IO.Path]::GetTempPath()) ('nexo-reservations-' + [guid]::NewGuid().ToString('N'))
$workers = @()

function Expect-Failure([scriptblock]$Operation, [string]$Explanation) {
    try { & $Operation } catch {
        if ($_.Exception.Message -notmatch $Explanation) { throw }
        return
    }
    throw "La operación debía fallar: $Explanation"
}

function Set-FixtureTask([string]$Id, [string]$Owner, [string]$Status, [string]$Scope, [string]$Depends = '—') {
    @"
# $Id
- Owner: $Owner
- Status: $Status
- Depends on: $Depends
- Owned paths: $Scope, docs/tasks/$Id.md
"@ | Set-Content -LiteralPath "docs/tasks/$Id.md"
}

New-Item -ItemType Directory -Path $fixture | Out-Null
Push-Location -LiteralPath $fixture
try {
    New-Item -ItemType Directory -Path tools,docs/tasks,docs/evidence | Out-Null
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'coordination.ps1') -Destination tools
    $coord = Join-Path $fixture 'tools/coordination.ps1'
    git init -q -b main
    git config user.name 'Test Nexo'
    git config user.email 'test@example.invalid'
    git config core.autocrlf false
    '/.nexo/' | Set-Content .gitignore
    'initial' | Set-Content Cargo.toml
    'initial' | Set-Content user.txt
    Set-FixtureTask C-001 Codex REVIEW 'core.txt'
    Set-FixtureTask C-002 Codex READY 'Cargo.toml, core.txt'
    Set-FixtureTask A-001 Antigravity READY 'Cargo.toml, ui.txt'
    Set-FixtureTask C-003 Codex READY 'later.txt' 'C-001'
    Set-FixtureTask C-004 Codex READY 'ui.txt'
    'fixture' | Set-Content docs/evidence/fixture.md
    git add .
    git commit -qm 'fixture'

    Expect-Failure { & $coord Reserve -Agent Codex -Task C-003 -Paths later.txt } 'Dependencia pendiente'
    Expect-Failure { & $coord Reserve -Agent Antigravity -Task A-001 -Paths Cargo.toml } 'Falta autorización'
    & $coord Grant -Agent Codex -Task A-001 -Paths Cargo.toml -Message 'fixture agreement'
    foreach ($claim in @(@('Codex','C-002'), @('Antigravity','A-001'))) {
        $command = @'
try {
    $reservation = & $env:NEXO_TEST_COORD Reserve -Agent $env:NEXO_TEST_AGENT -Task $env:NEXO_TEST_TASK -Paths Cargo.toml
    @{ Agent=$env:NEXO_TEST_AGENT; Task=$env:NEXO_TEST_TASK; Token=$reservation.Token } | ConvertTo-Json -Compress
} catch {
    @{ Error=$_.Exception.Message } | ConvertTo-Json -Compress
}
'@
        $start = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
        $start.UseShellExecute = $false
        $start.RedirectStandardOutput = $true
        $start.StandardOutputEncoding = [Text.UTF8Encoding]::new()
        $start.Environment['NEXO_TEST_COORD'] = $coord
        $start.Environment['NEXO_TEST_AGENT'] = $claim[0]
        $start.Environment['NEXO_TEST_TASK'] = $claim[1]
        foreach ($argument in @('-NoProfile','-NonInteractive','-EncodedCommand',
            [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("[Console]::OutputEncoding = [Text.UTF8Encoding]::new()`n$command")))) {
            $start.ArgumentList.Add($argument)
        }
        $workers += [Diagnostics.Process]::Start($start)
    }
    $results = @(foreach ($worker in $workers) {
        if (-not $worker.WaitForExit(30000)) { throw 'Un proceso de reserva no terminó.' }
        $worker.StandardOutput.ReadToEnd() | ConvertFrom-Json
    })
    $winner = @($results | Where-Object Token)
    $loser = @($results | Where-Object Error)
    if ($winner.Count -ne 1 -or $loser.Count -ne 1 -or $loser[0].Error -notmatch 'Conflicto') {
        throw "La carrera debía admitir uno solo: $($results | ConvertTo-Json -Compress)"
    }
    & $coord Release -Agent $winner[0].Agent -Task $winner[0].Task -Token $winner[0].Token

    'edición externa' | Set-Content user.txt
    $c = & $coord Reserve -Agent Codex -Task C-002 -Paths core.txt
    $a = & $coord Reserve -Agent Antigravity -Task A-001 -Paths ui.txt
    Expect-Failure { & $coord Extend -Agent Codex -Task C-002 -Token $c.Token -Paths '../outside' } 'inválida'
    Expect-Failure { & $coord Renew -Agent Codex -Task C-002 -Token invalid } 'propietario y token'
    'core' | Set-Content core.txt
    'ui' | Set-Content ui.txt
    Set-FixtureTask C-002 Codex REVIEW 'Cargo.toml, core.txt'
    Set-FixtureTask A-001 Antigravity REVIEW 'Cargo.toml, ui.txt'
    & $coord Submit -Agent Codex -Task C-002 -Token $c.Token
    & $coord Submit -Agent Antigravity -Task A-001 -Token $a.Token
    Expect-Failure { & $coord Commit -Agent Antigravity -Task A-001 -Message 'ui [A-001]' } 'exclusiva'
    'core changed after submit' | Set-Content core.txt
    Expect-Failure { & $coord Commit -Agent Codex -Task C-002 -Message 'core [C-002]' } 'después de Submit'
    & $coord Resume -Agent Codex -Task C-002 -Token $c.Token
    & $coord Submit -Agent Codex -Task C-002 -Token $c.Token
    git add user.txt
    Expect-Failure { & $coord Commit -Agent Codex -Task C-002 -Message 'core [C-002]' } 'índice contiene cambios'
    git restore --staged -- user.txt
    $commit = & $coord Commit -Agent Codex -Task C-002 -Message 'core [C-002]'
    if ((& $coord Commit -Agent Codex -Task C-002) -ne $commit) { throw 'El reintento generó otro commit.' }
    $paths = @(git diff-tree --no-commit-id --name-only -r $commit)
    if (($paths -join ',') -ne 'core.txt,docs/tasks/C-002.md') { throw "El commit contaminó otras rutas: $paths" }
    & $coord Release -Agent Codex -Task C-002 -Token $c.Token

    # Simula el paso del tiempo cuando todas las operaciones anteriores han terminado.
    $statePath = Join-Path $fixture '.nexo/reservations.json'
    $state = Get-Content -Raw $statePath | ConvertFrom-Json -AsHashtable -DateKind String
    $state.leases['A-001'].expires = [DateTimeOffset]::UtcNow.AddMinutes(-1).ToString('o')
    [void]$state.leases['A-001'].Remove('reviewDue')
    $state | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $statePath
    $frozen = & $coord List | Where-Object Task -eq 'A-001'
    if ($frozen.Expired -or -not $frozen.CredentialExpired -or -not $frozen.ReviewDue) {
        throw 'La migración debe preservar la entrega y exponer su seguimiento.'
    }
    Expect-Failure { & $coord Reserve -Agent Codex -Task C-004 -Paths ui.txt } 'Conflicto'
    Expect-Failure { & $coord Resume -Agent Antigravity -Task A-001 -Token $a.Token } 'vencida'
    Expect-Failure { & $coord Renew -Agent Antigravity -Task A-001 -Token $a.Token } 'vencida'
    Expect-Failure { & $coord Recover -Agent Codex -Task A-001 -Message 'fixture' } 'confirmación'
    $recovered = & $coord Recover -Agent Codex -Task A-001 -ConfirmedStopped -Message 'fixture'
    if ($recovered.Token -eq $a.Token -or (Get-Content ui.txt) -ne 'ui') { throw 'La recuperación debe preservar archivos y rotar el token.' }
    Expect-Failure { & $coord Release -Agent Antigravity -Task A-001 -Token $a.Token } 'propietario y token'
    if ((& $coord List | Where-Object Task -eq 'A-001').Phase -ne 'submitted') {
        throw 'Rotar una credencial no debe reabrir la entrega intacta.'
    }
    Expect-Failure { & $coord Extend -Agent Antigravity -Task A-001 -Token $recovered.Token -Paths Cargo.toml } 'congelada'
    $rotated = & $coord Recover -Agent Codex -Task A-001 -RotateCredential -ConfirmedStopped -Message 'fixture exposed'
    if ($rotated.Token -eq $recovered.Token) { throw 'La rotación explícita debe invalidar la credencial.' }
    $state = Get-Content -Raw $statePath | ConvertFrom-Json -AsHashtable -DateKind String
    $state.leases['A-001'].expires = [DateTimeOffset]::UtcNow.AddMinutes(-1).ToString('o')
    $state | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $statePath
    $uiCommit = & $coord Commit -Agent Codex -Task A-001 -Message 'ui [A-001]'
    $paths = @(git diff-tree --no-commit-id --name-only -r $uiCommit)
    if (($paths -join ',') -ne 'docs/tasks/A-001.md,ui.txt') { throw "Rutas inesperadas: $paths" }
    Expect-Failure { & $coord Release -Agent Antigravity -Task A-001 -Token $rotated.Token } 'vencida'
    $closed = & $coord Recover -Agent Codex -Task A-001 -ConfirmedStopped -Message 'fixture committed and clean'
    if (-not $closed.Released) { throw 'La recuperación del commit limpio debe liberar la reserva.' }
    $admin = & $coord Reserve -Agent Codex -Task ADMIN -Paths docs/tasks/C-001.md
    $state = Get-Content -Raw $statePath | ConvertFrom-Json -AsHashtable -DateKind String
    $state.leases['ADMIN'].expires = [DateTimeOffset]::UtcNow.AddMinutes(-1).ToString('o')
    $state | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $statePath
    $released = & $coord Recover -Agent Codex -Task ADMIN -ConfirmedStopped -Message 'fixture clean'
    if (-not $admin.Token -or -not $released.Released -or @(& $coord List).Count) { throw 'La reserva vencida y limpia debe liberarse.' }
    $admin = & $coord Reserve -Agent Codex -Task ADMIN -Paths @('docs/tasks/C-001.md','docs/evidence/fixture.md')
    'race' | Add-Content docs/tasks/C-001.md
    $admin.Token | Set-Content docs/evidence/fixture.md
    Expect-Failure { & $coord Submit -Agent Codex -Task ADMIN -Token $admin.Token } 'Retira la credencial'
    'fixture' | Set-Content docs/evidence/fixture.md
    & $coord Submit -Agent Codex -Task ADMIN -Token $admin.Token
    $race = @()
    foreach ($action in 'Commit','Resume') {
        $command = @'
try {
    if ($env:NEXO_TEST_ACTION -eq 'Commit') {
        & $env:NEXO_TEST_COORD Commit -Agent Codex -Task ADMIN -Message 'race [ADMIN]' | Out-Null
    } else {
        & $env:NEXO_TEST_COORD Resume -Agent Codex -Task ADMIN -Token $env:NEXO_TEST_FIXTURE_TOKEN
    }
    @{ Passed=$true } | ConvertTo-Json -Compress
} catch {
    @{ Passed=$false } | ConvertTo-Json -Compress
}
'@
        $start = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
        $start.UseShellExecute = $false
        $start.RedirectStandardOutput = $true
        $start.Environment['NEXO_TEST_COORD'] = $coord
        $start.Environment['NEXO_TEST_ACTION'] = $action
        $start.Environment['NEXO_TEST_FIXTURE_TOKEN'] = $admin.Token
        foreach ($argument in @('-NoProfile','-NonInteractive','-EncodedCommand',
            [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command)))) {
            $start.ArgumentList.Add($argument)
        }
        $race += [Diagnostics.Process]::Start($start)
    }
    $workers += $race
    $outcomes = @(foreach ($worker in $race) {
        if (-not $worker.WaitForExit(30000)) { throw 'La carrera Commit/Resume no terminó.' }
        $worker.StandardOutput.ReadToEnd() | ConvertFrom-Json
    })
    if (@($outcomes | Where-Object Passed).Count -ne 1) { throw 'Commit y Resume deben excluirse.' }
    if ((& $coord List).Phase -eq 'editing') {
        & $coord Submit -Agent Codex -Task ADMIN -Token $admin.Token
        & $coord Commit -Agent Codex -Task ADMIN -Message 'race [ADMIN]' | Out-Null
    }
    & $coord Release -Agent Codex -Task ADMIN -Token $admin.Token
    if ((git status --porcelain) -ne ' M user.txt') { throw 'Se modificó la edición externa o quedaron cambios adicionales.' }
    'OK: carrera, alcance, dependencias, permisos, congelación, commits acotados y recuperación.'
} finally {
    $active = @($workers | Where-Object { -not $_.HasExited })
    foreach ($worker in $workers) { $worker.Dispose() }
    Pop-Location
    # Solo se elimina el directorio único creado por esta prueba bajo el TEMP actual.
    $resolved = (Resolve-Path -LiteralPath $fixture).ProviderPath
    if (-not $active.Count -and [IO.Path]::GetDirectoryName($resolved) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -and
        [IO.Path]::GetFileName($resolved) -match '^nexo-reservations-[a-f0-9]{32}$') {
        foreach ($item in Get-ChildItem -LiteralPath $resolved -Recurse -Force) {
            if ($item.Attributes -band [IO.FileAttributes]::ReadOnly) {
                $item.Attributes = $item.Attributes -band (-bnot [IO.FileAttributes]::ReadOnly)
            }
        }
        [IO.Directory]::Delete($resolved, $true)
    }
}
