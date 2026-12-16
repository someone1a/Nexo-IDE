[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateRange(1, 2147483647)]
    [int] $ProcessId,

    [ValidateRange(1, 600)]
    [int] $DurationSeconds = 60
)

$ErrorActionPreference = 'Stop'
$subject = Get-Process -Id $ProcessId
try {
    $exe = $subject.Path
    if (-not $exe) {
        throw 'No se pudo leer la ruta del ejecutable.'
    }
    $hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
    $processors = [Environment]::ProcessorCount
    $samples = [Collections.Generic.List[object]]::new()
    $started = [DateTimeOffset]::UtcNow
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $firstSampleMs = 0
    for ($second = 0; $second -le $DurationSeconds; $second++) {
        $deadline = $firstSampleMs + $second * 1000
        while (($remaining = $deadline - $clock.Elapsed.TotalMilliseconds) -gt 0) {
            Start-Sleep -Milliseconds ([int][Math]::Ceiling($remaining))
        }
        $subject.Refresh()
        if ($subject.HasExited) {
            throw 'El proceso terminó durante la medición.'
        }
        $elapsedMs = $clock.Elapsed.TotalMilliseconds
        if ($second -eq 0) {
            $firstSampleMs = $elapsedMs
        }
        $samples.Add([ordered]@{
            elapsedSeconds = $elapsedMs / 1000
            cpuSeconds = $subject.TotalProcessorTime.TotalSeconds
            workingSetBytes = $subject.WorkingSet64
            privateBytes = $subject.PrivateMemorySize64
        })
    }

    $elapsed = $samples[-1].elapsedSeconds - $samples[0].elapsedSeconds
    $cpu = $samples[-1].cpuSeconds - $samples[0].cpuSeconds
    $workingSet = $samples | ForEach-Object { $_.workingSetBytes } | Measure-Object -Average -Maximum
    $private = $samples | ForEach-Object { $_.privateBytes } | Measure-Object -Average -Maximum
    [ordered]@{
        startedUtc = $started.ToString('o')
        processId = $ProcessId
        executable = $exe
        sha256 = $hash
        os = [Runtime.InteropServices.RuntimeInformation]::OSDescription
        osArchitecture = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        logicalProcessors = $processors
        elapsedSeconds = [Math]::Round($elapsed, 3)
        processCpuPercent = [Math]::Round(100 * $cpu / ($elapsed * $processors), 4)
        meanWorkingSetMiB = [Math]::Round($workingSet.Average / 1MB, 2)
        peakWorkingSetMiB = [Math]::Round($workingSet.Maximum / 1MB, 2)
        meanPrivateMiB = [Math]::Round($private.Average / 1MB, 2)
        peakPrivateMiB = [Math]::Round($private.Maximum / 1MB, 2)
        samples = $samples.ToArray()
    } | ConvertTo-Json -Depth 4
} finally {
    $subject.Dispose()
}
