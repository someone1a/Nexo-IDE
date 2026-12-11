#requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position=0)]
    [ValidateSet('List','Reserve','Extend','Renew','Submit','Resume','Commit','Release','Recover','Grant')]
    [string]$Action,
    [ValidateSet('Codex','Antigravity')]
    [string]$Agent,
    [string]$Task,
    [string[]]$Paths = @(),
    [string]$Token,
    [ValidateRange(1,480)]
    [int]$Minutes = 60,
    [string]$Message,
    [switch]$ConfirmedStopped,
    [switch]$RotateCredential
)

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$runtime = Join-Path $root '.nexo'
$stateFile = Join-Path $runtime 'reservations.json'
$script:state = $null

function Invoke-RepoGit {
    param([string[]]$Arguments, [switch]$AllowNoMatch)
    $start = [Diagnostics.ProcessStartInfo]::new('git')
    $start.WorkingDirectory = $root
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.StandardOutputEncoding = [Text.UTF8Encoding]::new($false, $true)
    foreach ($name in @($start.Environment.Keys)) {
        if ($name -like 'GIT_*') { [void]$start.Environment.Remove($name) }
    }
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    if ($Arguments[0] -ne 'check-ignore') { $start.ArgumentList.Add('--literal-pathspecs') }
    foreach ($argument in $Arguments) {
        $start.ArgumentList.Add($argument)
    }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $output = $process.StandardOutput.ReadToEnd()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0 -and -not ($AllowNoMatch -and $process.ExitCode -eq 1)) {
            throw "Git $($Arguments[0]) falló ($($process.ExitCode))."
        }
        return $output
    } finally {
        $process.Dispose()
    }
}

function Save-State {
    $next = Join-Path $runtime ([guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::WriteAllText($next, ($state | ConvertTo-Json -Depth 12))
        if ([IO.File]::Exists($stateFile)) {
            [IO.File]::Replace($next, $stateFile, [NullString]::Value)
        } else {
            [IO.File]::Move($next, $stateFile)
        }
    } finally {
        if ([IO.File]::Exists($next)) { [IO.File]::Delete($next) }
    }
}

function Assert-RegularItem([string]$ItemPath) {
    $item = Get-Item -LiteralPath $ItemPath -Force -ErrorAction SilentlyContinue
    if ($item -and (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.LinkType -eq 'HardLink')) {
        throw "Enlace o punto de reanálisis no permitido: $ItemPath"
    }
}

function Normalize-Paths([string[]]$Requested) {
    if (-not $Requested.Count) { throw 'Indica rutas exactas de archivos con -Paths.' }
    $unique = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($original in $Requested) {
        $path = $original.Replace('\','/')
        $absolute = $root
        foreach ($part in $path.Split('/')) {
            if (-not $part -or $part -match '[<>:"|?*~\x00-\x1f]|[. ]$|^(CON|PRN|AUX|NUL|COM[1-9¹²³]|LPT[1-9¹²³])(?:\.|$)') {
                throw "Ruta de archivo inválida: $original"
            }
            if ($part -in '.git','.nexo') { throw "Ruta interna: $original" }
            $absolute = Join-Path $absolute $part
            Assert-RegularItem $absolute
        }
        if ([IO.Directory]::Exists($absolute)) { throw "Se esperaba un archivo: $original" }
        foreach ($existing in $unique) {
            if ($path.StartsWith("$existing/", [StringComparison]::OrdinalIgnoreCase) -or
                $existing.StartsWith("$path/", [StringComparison]::OrdinalIgnoreCase)) {
                throw "Las rutas se solapan: $path / $existing"
            }
        }
        if ($unique.Add($path)) { $path }
    }
}

function Get-Field([string]$Text, [string]$Name) {
    $match = [regex]::Match($Text, "(?m)^- ${Name}: ([^\r\n]+)")
    if (-not $match.Success) { throw "Campo de ficha ausente: $Name" }
    return $match.Groups[1].Value.Trim()
}

function Get-TaskFile([string]$Id) {
    if ($Id -cnotmatch '^[CA]-[0-9]{3}(-S[0-9]{2})?$') { throw "ID inválido: $Id" }
    return "docs/tasks/$Id.md"
}

function Get-TaskAtHead([string]$Id) {
    $path = Get-TaskFile $Id
    return Invoke-RepoGit @('show', "HEAD:$path")
}

function Test-Shared([string]$Path) {
    return $Path -match '^(Cargo\.(toml|lock)$|rust-toolchain(\.toml)?$|\.cargo/|\.github/|docs/(contracts|adr)/|docs/architecture\.md$|crates/[^/]+/Cargo\.toml$)'
}

function Get-DirtyPaths {
    $tracked = Invoke-RepoGit @('diff','--no-renames','--name-only','-z','HEAD','--')
    $new = Invoke-RepoGit @('ls-files','--others','--exclude-standard','-z','--')
    return @((($tracked + $new).Split([char]0, [StringSplitOptions]::RemoveEmptyEntries)) | Sort-Object -Unique)
}

function Assert-CanReserve([string[]]$Requested, [string]$Id) {
    if ($Id -eq 'ADMIN') {
        if ($Agent -ne 'Codex') { throw 'ADMIN es responsabilidad de Codex.' }
        $scope = 'docs/tasks/**, docs/evidence/**'
    } else {
        $scope = Get-Field (Get-TaskAtHead $Id) 'Owned paths'
    }
    $patterns = foreach ($entry in ($scope -split ',\s*')) {
        if ($entry.EndsWith('/**')) { '^' + [regex]::Escape($entry.Substring(0,$entry.Length-2)) }
        else { '^' + [regex]::Escape($entry) + '$' }
    }
    $dirty = Get-DirtyPaths
    foreach ($path in $Requested) {
        $shared = Test-Shared $path
        $granted = $state.grants.Contains($Id) -and $path -in $state.grants[$Id].paths
        if ($path -ieq 'docs/tasks/INDEX.md' -and $Id -ne 'ADMIN') { throw 'El índice requiere ADMIN.' }
        if (($path -notmatch ($patterns -join '|')) -and -not ($shared -and $granted)) { throw "Fuera de alcance: $path" }
        if ($shared -and $Agent -eq 'Antigravity' -and -not $granted) { throw "Falta autorización de Codex para el archivo compartido: $path" }
        foreach ($other in $state.leases.Keys) {
            foreach ($held in $state.leases[$other].paths) {
                if ($other -ne $Id -and ($path -ieq $held -or
                    $path.StartsWith("$held/", [StringComparison]::OrdinalIgnoreCase) -or
                    $held.StartsWith("$path/", [StringComparison]::OrdinalIgnoreCase))) {
                    throw "Conflicto con ${other}: $path / $held"
                }
            }
        }
        foreach ($existing in $dirty) {
            if ($existing -ieq $path -or $existing.StartsWith("$path/", [StringComparison]::OrdinalIgnoreCase) -or
                $path.StartsWith("$existing/", [StringComparison]::OrdinalIgnoreCase)) {
                throw "Hay cambios sin atribuir: $existing"
            }
        }
        $ignored = Invoke-RepoGit @('check-ignore','--',$path) -AllowNoMatch
        if ($ignored) { throw "Archivo ignorado por Git: $path" }
    }
}

function Assert-Identity {
    if (-not $Agent -or -not $Task) { throw 'Se requieren -Agent y -Task.' }
    if ($Task -cne 'ADMIN') { [void](Get-TaskFile $Task) }
}

function Set-Expiration($Lease) {
    $Lease.expires = [DateTimeOffset]::UtcNow.AddMinutes($Minutes).ToString('o')
}

function Test-Expired($Lease) {
    return [DateTimeOffset]::Parse($Lease.expires) -le [DateTimeOffset]::UtcNow
}

function Get-ExistingLease {
    if (-not $state.leases.Contains($Task)) { throw "Sin reserva: $Task" }
    return $state.leases[$Task]
}

function Get-MyLease {
    $lease = Get-ExistingLease
    if ($lease.owner -ne $Agent -or -not $Token -or $lease.token -cne $Token) { throw 'La reserva requiere su propietario y token.' }
    if (Test-Expired $lease) { throw 'Reserva vencida. Codex debe ejecutar Recover.' }
    return $lease
}

function Assert-Integrator {
    if ($Agent -ne 'Codex') { throw 'Operación exclusiva de Codex.' }
}

function Assert-SafeGit {
    if ((Invoke-RepoGit @('symbolic-ref','--short','HEAD')).Trim() -ne 'main') { throw 'Se requiere main.' }
    foreach ($marker in 'MERGE_HEAD','CHERRY_PICK_HEAD','REVERT_HEAD','rebase-apply','rebase-merge','sequencer','BISECT_START','index.lock') {
        if (Test-Path -LiteralPath (Join-Path $root ".git/$marker")) { throw "Git tiene una operación en curso: $marker" }
    }
    if (Invoke-RepoGit @('diff','--cached','--name-only','-z','--')) { throw 'El índice contiene cambios. Codex debe inspeccionarlos antes de continuar.' }
}

function Assert-EvidenceHasNoCredential([string[]]$Reserved) {
    $credentials = @($state.leases.Values | ForEach-Object { $_.token } | Where-Object { $_ })
    foreach ($path in $Reserved | Where-Object { $_ -match '^docs/evidence/.*\.md$' }) {
        $absolute = Join-Path $root $path
        if ([IO.File]::Exists($absolute) -and
            (Select-String -LiteralPath $absolute -Pattern $credentials -SimpleMatch -Quiet)) {
            throw "Retira la credencial de coordinación de la evidencia: $path"
        }
    }
}
function Get-DeliverySnapshot([string[]]$Reserved) {
    $paths = @(Normalize-Paths $Reserved)
    foreach ($path in (Get-DirtyPaths | Where-Object { $_ -in $paths })) {
        $absolute = Join-Path $root $path
        $hash = if ([IO.File]::Exists($absolute)) { (Get-FileHash -LiteralPath $absolute).Hash } else { 'deleted' }
        "$hash $path"
    }
}

Assert-RegularItem $runtime
[void][IO.Directory]::CreateDirectory($runtime)
$lockPath = Join-Path $runtime 'coordination.lock'
Assert-RegularItem $lockPath
$lock = $null
$deadline = [DateTimeOffset]::UtcNow.AddSeconds(10)
while (-not $lock) {
    try {
        $lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
    } catch [IO.IOException] {
        if ([DateTimeOffset]::UtcNow -ge $deadline) { throw 'Coordinación ocupada. Reintenta sin borrar el archivo de bloqueo.' }
        Start-Sleep -Milliseconds 100
    }
}

try {
    Assert-RegularItem $stateFile
    $state = @{ version = 1; leases = @{}; grants = @{} }
    if ([IO.File]::Exists($stateFile)) {
        $state = [IO.File]::ReadAllText($stateFile) | ConvertFrom-Json -AsHashtable -DateKind String
        if ($state.version -ne 1 -or $state.leases -isnot [Collections.IDictionary] -or $state.grants -isnot [Collections.IDictionary]) {
            throw 'Registro local inválido. Inspección manual requerida.'
        }
    } elseif ($lock.Length -gt 0) {
        throw 'Se perdió el registro local de reservas. Inspección manual requerida.'
    } else {
        Save-State
    }
    if ($lock.Length -eq 0) {
        $lock.WriteByte(1)
        $lock.Flush($true)
    }
    if ($Action -eq 'List') {
        foreach ($id in $state.leases.Keys | Sort-Object) {
            $lease = $state.leases[$id]
            [pscustomobject]@{ Task=$id; Owner=$lease.owner; Phase=$lease.phase; Expires=$lease.expires;
                Expired=($lease.phase -ne 'submitted' -and (Test-Expired $lease))
                CredentialExpired=(Test-Expired $lease)
                ReviewDue=if ($lease.phase -eq 'submitted') { $lease.reviewDue ?? $lease.expires }
                Paths=$lease.paths; Base=$lease.base; Commit=$lease.commit }
        }
        return
    }
    Assert-Identity
    if ($RotateCredential -and $Action -ne 'Recover') { throw 'RotateCredential solo se admite con Recover.' }
    Assert-SafeGit
    switch ($Action) {
        'Reserve' {
            if ($state.leases.Contains($Task) -or @($state.leases.Values | Where-Object owner -eq $Agent).Count) {
                throw 'La tarea o el agente ya tiene una reserva.'
            }
            $requested = @(Normalize-Paths $Paths)
            if ($Task -ne 'ADMIN') {
                $text = Get-TaskAtHead $Task
                if ((Get-Field $text 'Owner') -ne $Agent -or (Get-Field $text 'Status') -ne 'READY') { throw 'Se requiere tarea propia READY en HEAD.' }
                foreach ($id in ((Get-Field $text 'Depends on') -split ',\s*')) {
                    if ($id -ne '—' -and (Get-Field (Get-TaskAtHead $id) 'Status') -ne 'DONE') { throw "Dependencia pendiente: $id" }
                }
                $requested = @(Normalize-Paths ($requested + (Get-TaskFile $Task)))
            }
            Assert-CanReserve $requested $Task
            $lease = @{ owner=$Agent; paths=$requested; phase='editing'; id=[guid]::NewGuid().ToString('N');
                token=[guid]::NewGuid().ToString('N'); base=(Invoke-RepoGit @('rev-parse','HEAD')).Trim(); commit=$null; expires=$null }
            Set-Expiration $lease
            $state.leases[$Task] = $lease
            Save-State
            [pscustomobject]@{ Task=$Task; Token=$lease.token; Base=$lease.base; Expires=$lease.expires }
        }
        'Extend' {
            $lease = Get-MyLease
            if ($lease.phase -ne 'editing') { throw 'La entrega está congelada.' }
            $requested = @(Normalize-Paths $Paths | Where-Object { $_ -notin $lease.paths })
            Assert-CanReserve $requested $Task
            $null = Normalize-Paths (@($lease.paths) + $requested)
            $lease.paths = @($lease.paths) + $requested
            Save-State
        }
        'Renew' {
            $lease = Get-MyLease
            if ($lease.phase -ne 'editing') { throw 'Solo se renueva una reserva en edición.' }
            Set-Expiration $lease
            Save-State
        }
        'Submit' {
            $lease = Get-MyLease
            if ($lease.phase -ne 'editing') { throw 'Se requiere una reserva en edición.' }
            if ($Task -ne 'ADMIN' -and (Get-Field (Get-Content -Raw -LiteralPath (Join-Path $root (Get-TaskFile $Task))) 'Status') -notin 'REVIEW','BLOCKED') {
                throw 'Registra REVIEW o BLOCKED en la ficha antes de entregar.'
            }
            Assert-EvidenceHasNoCredential $lease.paths
            $lease.snapshot = @(Get-DeliverySnapshot $lease.paths)
            if (-not $lease.snapshot.Count) { throw 'La reserva no tiene cambios para entregar.' }
            $lease.phase = 'submitted'
            $lease.reviewDue = [DateTimeOffset]::UtcNow.AddDays(2).ToString('o')
            Save-State
        }
        'Resume' {
            $lease = Get-MyLease
            if ($lease.phase -ne 'submitted') { throw 'Se requiere una entrega congelada sin commit.' }
            if ((Invoke-RepoGit @('log','-1','--format=%H','--fixed-strings',"--grep=Nexo-Reservation: $($lease.id)",'HEAD')).Trim()) {
                throw 'Ya existe un commit para esta entrega. Codex debe registrarlo con Commit.'
            }
            $lease.phase = 'editing'
            [void]$lease.Remove('reviewDue')
            Set-Expiration $lease
            Save-State
        }
        'Commit' {
            Assert-Integrator
            $lease = Get-ExistingLease
            if ($lease.phase -notin 'submitted','committed') { throw 'Se requiere una entrega congelada.' }
            $marker = "Nexo-Reservation: $($lease.id)"
            $commit = (Invoke-RepoGit @('log','-1','--format=%H','--fixed-strings',"--grep=$marker",'HEAD')).Trim()
            if (-not $commit) {
                if ([string]::IsNullOrWhiteSpace($Message) -or $Message -match '[\r\n]' -or -not $Message.Contains("[$Task]")) {
                    throw "Indica un mensaje de una línea que incluya [$Task]."
                }
                $reserved = @(Normalize-Paths $lease.paths)
                $changed = @(Get-DirtyPaths | Where-Object { $_ -in $reserved })
                if (-not $changed.Count) { throw 'La reserva no tiene cambios para integrar.' }
                if ((@(Get-DeliverySnapshot $reserved) -join "`n") -cne (@($lease.snapshot) -join "`n")) {
                    throw 'La entrega cambió después de Submit. Inspección y recuperación requeridas.'
                }
                Assert-EvidenceHasNoCredential $reserved
                try {
                    [void](Invoke-RepoGit (@('add','--') + $changed))
                    [void](Invoke-RepoGit (@('commit','--only','-m',$Message,'-m',$marker,'--') + $changed))
                } finally {
                    # Restablece exclusivamente el índice de la entrega, incluso si falla un hook.
                    [void](Invoke-RepoGit (@('restore','--staged','--source=HEAD','--') + $changed))
                }
                $commit = (Invoke-RepoGit @('rev-parse','HEAD')).Trim()
            }
            $lease.commit = $commit
            $lease.phase = 'committed'
            [void]$lease.Remove('reviewDue')
            Save-State
            $commit
        }
        'Release' {
            $lease = Get-MyLease
            if (@(Get-DirtyPaths | Where-Object { $_ -in $lease.paths }).Count) { throw 'Hay cambios reservados sin integrar.' }
            [void]$state.leases.Remove($Task)
            [void]$state.grants.Remove($Task)
            Save-State
        }
        'Recover' {
            Assert-Integrator
            $lease = Get-ExistingLease
            if ((-not (Test-Expired $lease) -and -not $RotateCredential) -or -not $ConfirmedStopped -or [string]::IsNullOrWhiteSpace($Message)) {
                throw 'Se requiere vencimiento o rotación explícita, confirmación de cese y motivo documentado.'
            }
            $dirty = @(Get-DirtyPaths | Where-Object { $_ -in $lease.paths })
            if ($RotateCredential -or ($lease.phase -eq 'submitted' -and @($lease.snapshot).Count -gt 0 -and
                ((@(Get-DeliverySnapshot $lease.paths) -join "`n") -ceq (@($lease.snapshot) -join "`n")))) {
                $lease.token = [guid]::NewGuid().ToString('N')
                $lease.recovery = @{ time=[DateTimeOffset]::UtcNow.ToString('o'); reason=$Message; paths=$dirty }
                Set-Expiration $lease
                Save-State
                [pscustomobject]@{ Task=$Task; Owner=$lease.owner; Token=$lease.token; Preserved=$dirty; Expires=$lease.expires }
                return
            }
            if (-not $dirty.Count) {
                [void]$state.leases.Remove($Task)
                [void]$state.grants.Remove($Task)
                Save-State
                [pscustomobject]@{ Task=$Task; Released=$true; Reason=$Message }
            } else {
                $lease.token = [guid]::NewGuid().ToString('N')
                if ($lease.phase -eq 'committed' -or (Invoke-RepoGit @('log','-1','--format=%H','--fixed-strings',"--grep=Nexo-Reservation: $($lease.id)",'HEAD')).Trim()) {
                    $lease.id = [guid]::NewGuid().ToString('N')
                    $lease.commit = $null
                }
                $lease.phase = 'editing'
                [void]$lease.Remove('reviewDue')
                $lease.recovery = @{ time=[DateTimeOffset]::UtcNow.ToString('o'); reason=$Message; paths=$dirty }
                Set-Expiration $lease
                Save-State
                [pscustomobject]@{ Task=$Task; Owner=$lease.owner; Token=$lease.token; Preserved=$dirty; Expires=$lease.expires }
            }
        }
        'Grant' {
            Assert-Integrator
            if ($state.leases.Contains($Task) -or [string]::IsNullOrWhiteSpace($Message)) { throw 'Concede antes de reservar e indica el acuerdo.' }
            if ((Get-Field (Get-TaskAtHead $Task) 'Owner') -ne 'Antigravity') { throw 'Se exige una tarea de Antigravity.' }
            $requested = @(Normalize-Paths $Paths)
            foreach ($path in $requested) { if (-not (Test-Shared $path)) { throw "No es archivo compartido: $path" } }
            $state.grants[$Task] = @{ paths=$requested; reason=$Message }
            Save-State
        }
    }
} finally {
    $lock.Dispose()
}
