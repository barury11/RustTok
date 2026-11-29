param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$executablePath = (Resolve-Path $Executable).Path
$fixturePath = (Resolve-Path (Join-Path $PSScriptRoot '../fixtures/smoke.mp4')).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path

function Write-JsonReport([string]$Path, $Value) {
    $temporary = $Path + '.tmp-' + $PID
    [System.IO.File]::WriteAllText($temporary, ($Value | ConvertTo-Json -Depth 7),
        [System.Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $temporary -Destination $Path -Force
}

function Assert-ComposedFrame([string]$Name, [string]$Screenshot) {
    # MF can clear the whole destination. The native sidebar must survive the
    # decoded frame transfer and the following Direct2D drawing batch.
    $bmp = [System.IO.File]::ReadAllBytes($Screenshot)
    if ($bmp.Length -lt 54 -or $bmp[0] -ne 66 -or $bmp[1] -ne 77) {
        throw 'The diagnostic screenshot is not a BMP.'
    }
    $width = [BitConverter]::ToInt32($bmp, 18)
    $signedHeight = [BitConverter]::ToInt32($bmp, 22)
    $pixelStart = [BitConverter]::ToInt32($bmp, 10)
    $bits = [BitConverter]::ToInt16($bmp, 28)
    if ($width -le 10 -or [Math]::Abs([long]$signedHeight) -le 100 -or $bits -ne 32) {
        throw 'Unexpected diagnostic BMP dimensions or pixel format.'
    }
    $row = if ($signedHeight -lt 0) { 100 } else { [long]$signedHeight - 101 }
    $offset = [long]$pixelStart + ($row * $width + 10) * 4
    if ($pixelStart -lt 54 -or $offset -lt 0 -or $offset + 3 -ge $bmp.LongLength) {
        throw 'The diagnostic BMP pixel offset is invalid.'
    }
    $expectedBgr = @(26, 22, 21)
    for ($channel = 0; $channel -lt 3; $channel++) {
        if ([Math]::Abs([int]$bmp[$offset + $channel] - $expectedBgr[$channel]) -gt 1) {
            throw "$Name composition lost the sidebar background after media transfer."
        }
    }
}

function Invoke-Smoke([string]$Name, [string[]]$Arguments) {
    $report = Join-Path $outputPath "$Name.json"
    $screenshot = Join-Path $outputPath "$Name.bmp"
    $uiaReport = Join-Path $outputPath "$Name-uia.json"
    $processReport = Join-Path $outputPath "$Name-process.json"
    $requireIdleProbe = $Name -eq 'ui'
    $uiaHelper = Join-Path $PSScriptRoot 'uia-smoke.ps1'
    if ($requireIdleProbe -and -not (Test-Path -LiteralPath $uiaHelper)) {
        throw 'The mandatory native UIA probe helper is missing.'
    }
    foreach ($old in @($report, $screenshot, $uiaReport, $processReport)) {
        if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Force }
    }
    $allArguments = @($Arguments) + @('--report', $report, '--screenshot', $screenshot)
    if ($requireIdleProbe) { $allArguments += @('--smoke-hold-ms', '5000') }
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
    $startInfo.UseShellExecute = $false
    foreach ($argument in $allArguments) { $startInfo.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::Start($startInfo)
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $uiaProcess = $null
    $uiaStartedAt = 0L
    $sampleStartedAt = $null
    $sampleCpuStart = 0.0
    $metrics = $null
    try {
        while (-not $process.HasExited) {
            if ($clock.ElapsedMilliseconds -ge 40000) { throw "$Name smoke exceeded its 40-second deadline." }
            if ($uiaProcess -and -not $uiaProcess.HasExited -and
                ($clock.ElapsedMilliseconds - $uiaStartedAt) -ge 5000) {
                throw 'The native UIA probe exceeded its 5-second deadline.'
            }
            if ($requireIdleProbe -and $null -eq $sampleStartedAt -and (Test-Path -LiteralPath $report)) {
                $ready = $null
                try { $ready = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json } catch { }
                if ($ready -and $ready.passed -and $ready.kind -eq 'ui') {
                    $process.Refresh()
                    if ($process.HasExited) { throw 'The native UI did not remain alive for observation.' }
                    $sampleCpuStart = $process.TotalProcessorTime.TotalMilliseconds
                    $sampleStartedAt = $clock.Elapsed.TotalMilliseconds
                    $powershellPath = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
                    $uiaStart = [System.Diagnostics.ProcessStartInfo]::new($powershellPath)
                    $uiaStart.UseShellExecute = $false
                    $uiaStart.CreateNoWindow = $true
                    foreach ($argument in @('-NoProfile', '-NonInteractive', '-STA', '-File', $uiaHelper,
                        '-ProcessId', [string]$process.Id, '-Report', $uiaReport)) {
                        $uiaStart.ArgumentList.Add($argument)
                    }
                    $uiaStartedAt = $clock.ElapsedMilliseconds
                    $uiaProcess = [System.Diagnostics.Process]::Start($uiaStart)
                }
            }
            if ($null -ne $sampleStartedAt -and $null -eq $metrics -and
                ($clock.Elapsed.TotalMilliseconds - $sampleStartedAt) -ge 1000) {
                $process.Refresh()
                if ($process.HasExited) { throw 'RustTok exited before the native process sample completed.' }
                $cpuEnd = $process.TotalProcessorTime.TotalMilliseconds
                $sampleWallMs = $clock.Elapsed.TotalMilliseconds - $sampleStartedAt
                $cpuDeltaMs = $cpuEnd - $sampleCpuStart
                $metrics = [ordered]@{
                    schema_version = 1
                    kind = 'native-idle-ui-process-sample'
                    passed = $false
                    process_id = $process.Id
                    observer_process_id = $PID
                    uia_helper_process_id = $uiaProcess.Id
                    observed_at_utc = [DateTime]::UtcNow.ToString('o')
                    context = 'Ready empty UI; read-only UIA probe runs concurrently. CI observation, not a steady-state benchmark.'
                    private_bytes = $process.PrivateMemorySize64
                    working_set_bytes = $process.WorkingSet64
                    peak_working_set_bytes = $process.PeakWorkingSet64
                    thread_count = $process.Threads.Count
                    sample_wall_ms = [Math]::Round($sampleWallMs, 3)
                    cpu_delta_ms = [Math]::Round($cpuDeltaMs, 3)
                    cpu_percent_of_one_core = [Math]::Round(100.0 * $cpuDeltaMs / $sampleWallMs, 3)
                    logical_processor_count = [Environment]::ProcessorCount
                    children = @()
                    child_process_count = 0
                    helper_excluded_from_client_metrics = $true
                    error = $null
                }
                try {
                    # This filter names only RustTok's PID. The PowerShell UIA
                    # helper is a child of this harness, not of the client.
                    $childQuery = @{
                        ClassName = 'Win32_Process'
                        Filter = ("ParentProcessId = {0}" -f $process.Id)
                        OperationTimeoutSec = 2
                    }
                    $children = @(Get-CimInstance @childQuery |
                        Select-Object ProcessId, ParentProcessId, Name)
                    $process.Refresh()
                    if ($process.HasExited) { throw 'RustTok exited before child processes were observed.' }
                    $metrics.children = $children
                    $metrics.child_process_count = $children.Count
                    if ($children.Count -ne 0) { throw 'The idle native client unexpectedly spawned child processes.' }
                    if ($sampleWallMs -lt 1000 -or $cpuDeltaMs -lt 0 -or
                        $metrics.private_bytes -le 0 -or $metrics.working_set_bytes -le 0 -or $metrics.thread_count -lt 1) {
                        throw 'The native process observation is incomplete or invalid.'
                    }
                    $metrics.passed = $true
                } catch {
                    $metrics.error = $_.Exception.Message
                }
                Write-JsonReport -Path $processReport -Value $metrics
                if (-not $metrics.passed) { throw $metrics.error }
            }
            $remaining = 40000 - $clock.ElapsedMilliseconds
            if ($remaining -le 0) { throw "$Name smoke exceeded its 40-second deadline." }
            [void]$process.WaitForExit([int][Math]::Min(100, $remaining))
            $process.Refresh()
        }
        $process.Refresh()
        if (Test-Path -LiteralPath $report) { Get-Content -LiteralPath $report }
        if ($process.ExitCode -ne 0) { throw "$Name smoke exited with code $($process.ExitCode)." }
        if (-not (Test-Path -LiteralPath $report)) { throw "$Name smoke did not write a report." }
        $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
        if (-not $result.passed) { throw "$Name smoke report indicates failure." }
        if (-not (Test-Path -LiteralPath $screenshot)) { throw "$Name smoke did not capture its frame." }
        if ($Name -eq 'playback' -and $result.video_frames_transferred -lt 8) {
            throw 'Playback smoke did not transfer enough decoded video frames.'
        }
        if ($requireIdleProbe) {
            if ($null -eq $metrics -or -not $metrics.passed) { throw 'The required native process observation is missing.' }
            if (-not $uiaProcess) { throw 'The required native UIA probe did not start.' }
            $uiaRemaining = [Math]::Min(5000 - ($clock.ElapsedMilliseconds - $uiaStartedAt), 40000 - $clock.ElapsedMilliseconds)
            if (-not $uiaProcess.HasExited -and ($uiaRemaining -le 0 -or -not $uiaProcess.WaitForExit([int]$uiaRemaining))) {
                throw 'The native UIA probe exceeded its deadline.'
            }
            $uiaProcess.Refresh()
            if (Test-Path -LiteralPath $uiaReport) { Get-Content -LiteralPath $uiaReport }
            if ($uiaProcess.ExitCode -ne 0) { throw "Native UIA probe exited with code $($uiaProcess.ExitCode)." }
            if (-not (Test-Path -LiteralPath $uiaReport)) { throw 'The required native UIA report is missing.' }
            $uia = Get-Content -LiteralPath $uiaReport -Raw | ConvertFrom-Json
            if (-not $uia.passed -or -not $uia.read_only -or $uia.browser_provider_count -ne 0) {
                throw 'The native UIA report did not pass all required checks.'
            }
            Get-Content -LiteralPath $processReport
        }
        Assert-ComposedFrame -Name $Name -Screenshot $screenshot
    } finally {
        $clock.Stop()
        if ($uiaProcess) {
            try {
                if (-not $uiaProcess.HasExited) { $uiaProcess.Kill() }
            } catch [System.InvalidOperationException] {
                # It can exit between the liveness query and termination.
            } finally { $uiaProcess.Dispose() }
        }
        try {
            if (-not $process.HasExited) { $process.Kill() }
        } catch [System.InvalidOperationException] {
            # It can exit between the liveness query and termination.
        } finally { $process.Dispose() }
    }
}

Invoke-Smoke -Name 'ui' -Arguments @('--smoke-ui')
Invoke-Smoke -Name 'playback' -Arguments @('--smoke-test', $fixturePath)
