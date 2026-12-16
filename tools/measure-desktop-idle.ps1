[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateRange(1, 2147483647)]
    [int] $ProcessId,

    [ValidateRange(1, 600)]
    [int] $DurationSeconds = 60,

    # Optional overrides for servers with executable or script names unknown to Nexo.
    [ValidateRange(1, 2147483647)]
    [int[]] $LspProcessId = @()
)

$ErrorActionPreference = 'Stop'
$groups = @('nexo', 'shell', 'angularCli', 'node', 'lsp', 'other')

function Get-ProcessRole($record, $parentRole) {
    if ($record.ProcessId -eq $ProcessId) { return 'nexo' }
    if ($record.Name -match '^(powershell|pwsh|cmd)\.exe$') { return 'shell' }
    if ($record.ProcessId -in $LspProcessId -or
        $record.Name -match '^(rust-analyzer|clangd|gopls|pyright-langserver|typescript-language-server)(\.exe)?$' -or
        $record.CommandLine -match '(@angular[/\\]language-server|angular-language-server|typescript-language-server|tsserver\.js|vscode-(html|css|json|eslint)-language(server|service)|pyright-langserver|vscode-langservers-extracted)' -or
        $parentRole -eq 'lsp') { return 'lsp' }
    if ($record.Name -eq 'node.exe') {
        if ($record.CommandLine -match '(@angular[/\\]cli|[/\\]ng(?:\.js)?(?=["\s]|$)|\bng(?:\.cmd)?\s+serve\b)' -or
            $parentRole -eq 'angularCli') { return 'angularCli' }
        return 'node'
    }
    return 'other'
}

function Get-ProcessTreeSample($parentSample, [datetime] $rootStarted) {
    $records = @(Get-CimInstance -ClassName Win32_Process -Property ProcessId,ParentProcessId,Name,CreationDate,CommandLine)
    $children = @{}
    $queue = [Collections.Generic.Queue[object]]::new()
    foreach ($record in $records) {
        if (!$record.CreationDate) { continue }
        $id = [int]$record.ProcessId
        $parentId = [int]$record.ParentProcessId
        $created = $record.CreationDate.ToUniversalTime()
        $key = "$id/$($created.Ticks)"
        if ($id -eq $ProcessId -and [Math]::Abs(($created - $rootStarted).Ticks) -lt 10) {
            $queue.Enqueue(@{ Record = $record; ParentRole = $null })
        } elseif ($parentSample.ContainsKey($key)) {
            # Keep known descendants even when their original parent has exited.
            $queue.Enqueue(@{ Record = $record; ParentRole = $parentSample[$key].category })
        }
        if (!$children.ContainsKey($parentId)) {
            $children[$parentId] = [Collections.Generic.List[object]]::new()
        }
        $children[$parentId].Add($record)
    }

    $observed = @{}
    $visited = @{}
    $unreadable = 0
    while ($queue.Count) {
        $item = $queue.Dequeue()
        $record = $item.Record
        $id = [int]$record.ProcessId
        $created = $record.CreationDate.ToUniversalTime()
        $key = "$id/$($created.Ticks)"
        # A child predating the root cannot belong to this instance of the IDE.
        if ($visited.ContainsKey($key) -or ($id -ne $ProcessId -and $created -lt $rootStarted.AddTicks(-9))) { continue }
        $visited[$key] = $true
        $category = if ($parentSample.ContainsKey($key)) {
            $parentSample[$key].category
        } else {
            Get-ProcessRole $record $item.ParentRole
        }
        foreach ($child in $children[$id]) {
            if ($child.CreationDate -ge $record.CreationDate) {
                $queue.Enqueue(@{ Record = $child; ParentRole = $category })
            }
        }
        $process = $null
        try {
            $process = Get-Process -Id $id
            # CIM rounds creation time to microseconds. Recheck after opening the PID.
            if ([Math]::Abs(($process.StartTime.ToUniversalTime() - $created).Ticks) -ge 10) {
                throw "El PID $id se reutilizó durante la muestra."
            }
            $observed[$key] = [ordered]@{
                processId = $id
                parentProcessId = [int]$record.ParentProcessId
                name = $record.Name
                startedUtc = $created.ToString('o')
                category = $category
                cpuSeconds = $process.TotalProcessorTime.TotalSeconds
                workingSetBytes = $process.WorkingSet64
                privateBytes = $process.PrivateMemorySize64
            }
        } catch {
            if ($id -eq $ProcessId) { throw }
            $unreadable++
        } finally {
            if ($process) { $process.Dispose() }
        }
    }
    return @{ Observed = $observed; Unreadable = $unreadable }
}

function Get-ResourceSummary($measurements, [double] $elapsed, [int] $processors) {
    $cpu = $measurements[-1].cpuSeconds - $measurements[0].cpuSeconds
    $workingSet = $measurements | Measure-Object -Property workingSetBytes -Average -Maximum
    $private = $measurements | Measure-Object -Property privateBytes -Average -Maximum
    return [ordered]@{
        cpuPercent = [Math]::Round(100 * $cpu / ($elapsed * $processors), 4)
        meanWorkingSetMiB = [Math]::Round($workingSet.Average / 1MB, 2)
        peakWorkingSetMiB = [Math]::Round($workingSet.Maximum / 1MB, 2)
        meanPrivateMiB = [Math]::Round($private.Average / 1MB, 2)
        peakPrivateMiB = [Math]::Round($private.Maximum / 1MB, 2)
    }
}

$subject = Get-Process -Id $ProcessId
try {
    $exe = $subject.Path
    if (-not $exe) {
        throw 'No se pudo leer la ruta del ejecutable.'
    }
    $hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
    $processors = [Environment]::ProcessorCount
    $rootStarted = $subject.StartTime.ToUniversalTime()
    $samples = [Collections.Generic.List[object]]::new()
    $previous = @{}
    $groupCpu = @{}
    foreach ($group in $groups) { $groupCpu[$group] = 0.0 }
    $started = [DateTimeOffset]::UtcNow
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $firstSampleMs = 0
    for ($second = 0; $second -le $DurationSeconds; $second++) {
        $deadline = $firstSampleMs + $second * 1000
        while (($remaining = $deadline - $clock.Elapsed.TotalMilliseconds) -gt 0) {
            Start-Sleep -Milliseconds ([int][Math]::Ceiling($remaining))
        }
        $tree = Get-ProcessTreeSample $previous $rootStarted
        $observed = $tree.Observed
        $root = $observed.Values | Where-Object category -eq 'nexo'
        if (!$root) { throw 'El proceso raíz terminó o no pudo identificarse.' }
        $elapsedMs = $clock.Elapsed.TotalMilliseconds
        if ($second -eq 0) {
            $firstSampleMs = $elapsedMs
        }
        $totals = [ordered]@{}
        $aggregate = [ordered]@{ cpuSeconds = 0.0; workingSetBytes = [long]0; privateBytes = [long]0 }
        foreach ($group in $groups) {
            $totals[$group] = [ordered]@{ processCount = 0; cpuSeconds = 0.0; workingSetBytes = [long]0; privateBytes = [long]0 }
        }
        foreach ($key in $observed.Keys) {
            $entry = $observed[$key]
            $category = $entry.category
            $totals[$category].processCount++
            $totals[$category].workingSetBytes += $entry.workingSetBytes
            $totals[$category].privateBytes += $entry.privateBytes
            if ($previous.ContainsKey($key)) {
                $groupCpu[$category] += [Math]::Max(0.0, $entry.cpuSeconds - $previous[$key].cpuSeconds)
            }
        }
        foreach ($group in $groups) {
            $totals[$group].cpuSeconds = $groupCpu[$group]
            $aggregate.cpuSeconds += $totals[$group].cpuSeconds
            $aggregate.workingSetBytes += $totals[$group].workingSetBytes
            $aggregate.privateBytes += $totals[$group].privateBytes
        }
        $samples.Add([pscustomobject][ordered]@{
            elapsedSeconds = $elapsedMs / 1000
            cpuSeconds = $root.cpuSeconds
            workingSetBytes = $root.workingSetBytes
            privateBytes = $root.privateBytes
            tree = $aggregate
            categories = $totals
            processes = @($observed.Values | Sort-Object processId)
            unreadableTreeProcesses = $tree.Unreadable
        })
        $previous = $observed
    }

    $elapsed = $samples[-1].elapsedSeconds - $samples[0].elapsedSeconds
    $rootSummary = Get-ResourceSummary $samples $elapsed $processors
    $categorySummaries = [ordered]@{}
    foreach ($group in $groups) {
        $categorySummaries[$group] = Get-ResourceSummary @($samples | ForEach-Object { [pscustomobject]$_.categories[$group] }) $elapsed $processors
    }
    [ordered]@{
        startedUtc = $started.ToString('o')
        processId = $ProcessId
        executable = $exe
        sha256 = $hash
        os = [Runtime.InteropServices.RuntimeInformation]::OSDescription
        osArchitecture = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        logicalProcessors = $processors
        elapsedSeconds = [Math]::Round($elapsed, 3)
        processCpuPercent = $rootSummary.cpuPercent
        meanWorkingSetMiB = $rootSummary.meanWorkingSetMiB
        peakWorkingSetMiB = $rootSummary.peakWorkingSetMiB
        meanPrivateMiB = $rootSummary.meanPrivateMiB
        peakPrivateMiB = $rootSummary.peakPrivateMiB
        tree = Get-ResourceSummary @($samples | ForEach-Object { [pscustomobject]$_.tree }) $elapsed $processors
        categories = $categorySummaries
        treeMemoryNote = 'Summed working sets can count shared pages more than once.'
        treeCpuNote = 'Sampled CPU deltas can miss work before first observation or after last observation.'
        samples = $samples.ToArray()
    } | ConvertTo-Json -Depth 8
} finally {
    $subject.Dispose()
}
