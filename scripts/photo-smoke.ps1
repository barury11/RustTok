param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$executablePath = (Resolve-Path $Executable).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path
$report = Join-Path $outputPath 'native-photo.json'
$capture = Join-Path $outputPath 'native-photo.bmp'
$firstCapture = Join-Path $outputPath 'native-photo-first.bmp'
$stdoutPath = Join-Path $outputPath 'native-photo.stdout.log'
$stderrPath = Join-Path $outputPath 'native-photo.stderr.log'
$launchReport = Join-Path $outputPath 'native-photo-process.json'
foreach ($path in @($report, $capture, $firstCapture, $stdoutPath, $stderrPath, $launchReport)) {
    if (Test-Path $path) { Remove-Item -LiteralPath $path -Force }
}
$start = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$utf8 = [System.Text.UTF8Encoding]::new($false)
$start.StandardOutputEncoding = $utf8
$start.StandardErrorEncoding = $utf8
foreach ($argument in @('--smoke-photo', '--report', $report, '--screenshot', $capture)) {
    $start.ArgumentList.Add($argument)
}
$process = $null
$stdoutTask = $null
$stderrTask = $null
$timedOut = $false
$elapsed = [System.Diagnostics.Stopwatch]::StartNew()
try {
    $process = [System.Diagnostics.Process]::Start($start)
    # Drain both pipes asynchronously so error output cannot block the client.
    $stdoutTask = $process.StandardOutput.ReadToEndAsync()
    $stderrTask = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(130000)) {
        $timedOut = $true
        throw 'Native photo carousel timed out after 130 seconds.'
    }
    if ($process.ExitCode -ne 0) { throw "Native photo carousel exited with code $($process.ExitCode)." }
    if (-not (Test-Path $report)) { throw 'Native photo carousel produced no report.' }
    $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
    if (-not $result.passed) { throw 'Native photo carousel reported failure; inspect native-photo.json and captured logs.' }
    if (-not $result.passed -or -not $result.native_ui -or $result.browser_engine -or
        -not $result.native_https -or $result.account_features_verified -or
        $result.media_source_kind -ne 'native_photo' -or -not $result.photo_navigation_verified -or
        $result.photo_count -lt 2 -or $result.photo_index -ne 1 -or
        @($result.photo_indices_presented | Sort-Object -Unique).Count -lt 2 -or
        @($result.photo_pixel_fingerprints | Sort-Object -Unique).Count -lt 2) {
        throw 'The report does not prove two distinct native images and actual carousel navigation.'
    }
    if (-not $result.photo_audio_verified -or -not $result.photo_audio_has_audio -or
        $result.photo_audio_has_video -or $result.photo_audio_load_count -ne 1 -or
        -not $result.photo_audio_continuity_verified -or -not $result.photo_audio_muted -or
        $result.photo_audio_audibility_verified -or $result.playback_timer_interval_ms -ne 250 -or
        $result.video_frames_transferred -ne 0 -or -not $result.playback_from_cache) {
        throw 'The report does not prove one native audio source preserved across photo navigation.'
    }
    $before = [double]$result.photo_audio_seconds_before_navigation
    $afterAction = [double]$result.photo_audio_seconds_after_navigation
    $afterImage = [double]$result.photo_audio_seconds_after_second_image
    $playback = [double]$result.playback_seconds
    foreach ($time in @($before, $afterAction, $afterImage, $playback)) {
        if ([double]::IsNaN($time) -or [double]::IsInfinity($time)) {
            throw 'The native photo audio clock contains a non-finite value.'
        }
    }
    if ($before -le 0.5 -or $afterAction + 0.02 -lt $before -or
        $afterImage -lt $before + 0.1 -or $afterImage + 0.02 -lt $afterAction -or
        $playback + 0.02 -lt $afterImage) {
        throw 'The native audio clock did not advance continuously through photo navigation.'
    }
    if (-not (Test-Path $capture) -or -not (Test-Path $firstCapture)) {
        throw 'Native photo carousel is missing one of its two frame captures.'
    }
    Get-Content -LiteralPath $report
} finally {
    $exitCode = $null
    $processId = $null
    if ($null -ne $process) {
        $processId = $process.Id
        if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
        if ($process.HasExited) {
            $exitCode = $process.ExitCode
            if ($null -ne $stdoutTask) { [System.IO.File]::WriteAllText($stdoutPath, $stdoutTask.GetAwaiter().GetResult(), $utf8) }
            if ($null -ne $stderrTask) { [System.IO.File]::WriteAllText($stderrPath, $stderrTask.GetAwaiter().GetResult(), $utf8) }
        }
        $process.Dispose()
    }
    $elapsed.Stop()
    $diagnostic = [ordered]@{
        schema_version = 1
        process_id = $processId
        exit_code = $exitCode
        timed_out = $timedOut
        elapsed_ms = $elapsed.Elapsed.TotalMilliseconds
        report_exists = (Test-Path -LiteralPath $report)
        first_capture_exists = (Test-Path -LiteralPath $firstCapture)
        second_capture_exists = (Test-Path -LiteralPath $capture)
    }
    [System.IO.File]::WriteAllText($launchReport, ($diagnostic | ConvertTo-Json -Depth 4), $utf8)
    if (-not (Test-Path -LiteralPath $report)) {
        $failure = [ordered]@{
            schema_version = 1; passed = $false; kind = 'native_photo'
            diagnostic_source = 'process_harness'; stage = 'process_exit_without_report'
            process_id = $processId; exit_code = $exitCode; timed_out = $timedOut
            error = 'The native process ended before it wrote an application report; inspect captured stdout and stderr.'
        }
        [System.IO.File]::WriteAllText($report, ($failure | ConvertTo-Json -Depth 4), $utf8)
    }
    if ($timedOut -or $null -eq $exitCode -or $exitCode -ne 0) {
        Get-Content -LiteralPath $report
        if (Test-Path -LiteralPath $stderrPath) { Get-Content -LiteralPath $stderrPath }
    }
}
