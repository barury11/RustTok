param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path $Executable).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path
$report = Join-Path $outputPath 'native-tiktok.json'
$capture = Join-Path $outputPath 'native-tiktok.bmp'
$processReport = Join-Path $outputPath 'native-tiktok-process.json'
foreach ($path in @($report, $capture, $processReport)) {
    if (Test-Path $path) { Remove-Item -LiteralPath $path -Force }
}
$start = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
$start.UseShellExecute = $false
foreach ($argument in @('--smoke-native', '--report', $report, '--screenshot', $capture, '--smoke-hold-ms', '5000')) {
    $start.ArgumentList.Add($argument)
}
$process = [System.Diagnostics.Process]::Start($start)
$deadline = [System.Diagnostics.Stopwatch]::StartNew()
$observed = $false
try {
    while (-not $process.HasExited -and $deadline.Elapsed.TotalSeconds -lt 130) {
        if (-not $observed -and (Test-Path $report)) {
            # A report is written only after actual decoded frames and >2s of
            # playback. Reading it may briefly race the small atomic-less write.
            $result = $null
            try { $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json } catch { }
            if ($result -and $result.passed) {
                $process.Refresh()
                $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)" |
                    Select-Object ProcessId, Name)
                $moduleNames = @($process.Modules | ForEach-Object { $_.ModuleName })
                $browserModules = @($moduleNames | Where-Object { $_ -match 'webview|chrome|chromium|msedge|electron' })
                @{
                    process_id = $process.Id
                    working_set_bytes = $process.WorkingSet64
                    peak_working_set_bytes = $process.PeakWorkingSet64
                    private_bytes = $process.PrivateMemorySize64
                    thread_count = $process.Threads.Count
                    child_processes = $children
                    browser_modules = $browserModules
                    single_observation = $true
                    account_features_verified = $false
                } | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 $processReport
                if ($children.Count -ne 0 -or $browserModules.Count -ne 0) {
                    throw 'Native playback unexpectedly created child processes or loaded a browser module.'
                }
                $observed = $true
            }
        }
        Start-Sleep -Milliseconds 100
        $process.Refresh()
    }
    if (-not $process.HasExited) { throw 'Native public playback timed out after 130 seconds.' }
    if ($process.ExitCode -ne 0) { throw "Native public playback exited with code $($process.ExitCode)." }
    if (-not (Test-Path $report)) { throw 'Native public playback produced no success report.' }
    $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
    if (-not $result.passed -or -not $result.native_https -or $result.browser_engine -or
        -not $result.native_ui -or $result.media_source_kind -notin @('disk_cache', 'progressive_stream') -or
        $result.video_frames_transferred -lt 8 -or $result.playback_seconds -le 2 -or
        $result.public_video_count -lt 1) {
        throw 'The report does not prove native HTTPS retrieval and real native video playback.'
    }
    if ($result.media_source_kind -eq 'progressive_stream' -and
        ($null -eq $result.first_frame_downloaded_bytes -or $null -eq $result.first_frame_total_bytes -or
         $result.first_frame_downloaded_bytes -gt $result.first_frame_total_bytes)) {
        throw 'Progressive playback did not record a consistent first-frame byte observation.'
    }
    if (-not $observed -or -not (Test-Path $capture)) {
        throw 'Native process evidence or GPU frame capture is missing.'
    }
    Get-Content -LiteralPath $report
    Get-Content -LiteralPath $processReport
} finally {
    if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
    $process.Dispose()
}
