param(
    [string]$Executable = './target/release/rusttok.exe',
    [Parameter(Mandatory = $true)][string]$Video,
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
$videoPath = (Resolve-Path -LiteralPath $Video).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path -LiteralPath $Output).Path
$report = Join-Path $outputPath 'native-resume.json'
$capture = Join-Path $outputPath 'native-resume.bmp'
$stdoutPath = Join-Path $outputPath 'native-resume.stdout.log'
$stderrPath = Join-Path $outputPath 'native-resume.stderr.log'
foreach ($path in @($report, $capture, $stdoutPath, $stderrPath)) {
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
}
$utf8 = [System.Text.UTF8Encoding]::new($false)
$start = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$start.StandardOutputEncoding = $utf8
$start.StandardErrorEncoding = $utf8
foreach ($argument in @('--smoke-resume', $videoPath, '--report', $report, '--screenshot', $capture)) {
    $start.ArgumentList.Add($argument)
}
$process = $null
$stdoutTask = $null
$stderrTask = $null
$timedOut = $false
try {
    $process = [System.Diagnostics.Process]::Start($start)
    $stdoutTask = $process.StandardOutput.ReadToEndAsync()
    $stderrTask = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(40000)) {
        $timedOut = $true
        throw 'Native local resume timed out after 40 seconds.'
    }
    if ($process.ExitCode -ne 0) { throw "Native local resume exited with code $($process.ExitCode)." }
    if (-not (Test-Path -LiteralPath $report)) { throw 'Native local resume produced no report.' }
    $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
    if (-not $result.passed) { throw 'Native local resume reported failure; inspect native-resume.json.' }
    if ($result.kind -ne 'local_resume' -or -not $result.native_ui -or $result.browser_engine -or
        $result.native_https -or $result.account_features_verified -or
        $result.media_source_kind -ne 'direct_media' -or $result.playback_from_cache -or
        -not $result.resume_verified -or -not $result.resume_dpapi_round_trip_verified -or
        -not $result.resume_seek_completed -or -not $result.history_initially_empty -or
        $result.history_entry_count -ne 1 -or $result.resume_frames_presented -lt 8 -or
        $result.video_frames_transferred -lt 16) {
        throw 'The report does not prove actual local presentation, DPAPI restoration and new frames after resume.'
    }
    foreach ($name in @('resume_saved_seconds', 'resume_target_seconds', 'resume_first_present_seconds',
                        'resume_final_seconds', 'resume_duration_seconds', 'playback_seconds')) {
        if ($null -eq $result.$name) { throw "Missing resume clock field: $name." }
        $number = [double]$result.$name
        if ([double]::IsNaN($number) -or [double]::IsInfinity($number)) { throw "Invalid resume clock field: $name." }
    }
    $saved = [double]$result.resume_saved_seconds
    $target = [double]$result.resume_target_seconds
    $first = [double]$result.resume_first_present_seconds
    $final = [double]$result.resume_final_seconds
    $duration = [double]$result.resume_duration_seconds
    if ($saved -lt 1.0 -or [Math]::Abs($saved - $target) -gt 0.001 -or
        $target -le 0 -or $target -ge $duration - 0.25 -or $first + 0.1 -lt $target -or
        $final -lt $target + 0.5 -or $final -lt $first + 0.25 -or
        [double]$result.playback_seconds + 0.02 -lt $final) {
        throw 'The native playback clock did not resume from its persisted position and continue advancing.'
    }
    if (-not $result.fullscreen_verified -or -not $result.fullscreen_windowed_restore_verified -or
        -not $result.fullscreen_maximized_restore_verified -or -not $result.fullscreen_source_unchanged -or
        $result.fullscreen_source_load_count_before -ne $result.fullscreen_source_load_count_after -or
        $result.fullscreen_source_load_count_before -lt 2 -or $result.fullscreen_new_frames_presented -lt 15 -or
        $result.fullscreen_dpi_before -ne $result.fullscreen_dpi_after -or $result.fullscreen_dpi_before -le 0) {
        throw 'Fullscreen did not preserve source, new frames, window placement, maximization and DPI.'
    }
    if ($result.fullscreen_seconds_samples.Count -ne 6 -or
        $result.fullscreen_window_rect_before.Count -ne 4 -or
        $result.fullscreen_window_rect_after.Count -ne 4 -or
        $result.fullscreen_monitor_rect.Count -ne 4) {
        throw 'Missing fullscreen clock or actual Win32 geometry observations.'
    }
    $previous = $null
    foreach ($sample in $result.fullscreen_seconds_samples) {
        if ($null -eq $sample) { throw 'Missing fullscreen media clock sample.' }
        $seconds = [double]$sample
        if ([double]::IsNaN($seconds) -or [double]::IsInfinity($seconds) -or $seconds -lt $target -or
            ($null -ne $previous -and $seconds + 0.000001 -lt $previous + 0.15)) {
            throw 'Playback failed to advance continuously through fullscreen and both restoration paths.'
        }
        $previous = $seconds
    }
    if ($final + 0.02 -lt $previous) { throw 'Final media clock predates the fullscreen playback proof.' }
    for ($index = 0; $index -lt 4; $index++) {
        if ($result.fullscreen_window_rect_before[$index] -ne $result.fullscreen_window_rect_after[$index]) {
            throw 'Fullscreen changed the original window position or size.'
        }
    }
    if ($result.fullscreen_monitor_rect[2] -le $result.fullscreen_monitor_rect[0] -or
        $result.fullscreen_monitor_rect[3] -le $result.fullscreen_monitor_rect[1]) {
        throw 'Fullscreen monitor bounds are invalid.'
    }
    if (-not (Test-Path -LiteralPath $capture)) { throw 'Native local resume produced no frame capture.' }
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
    if (-not (Test-Path -LiteralPath $report)) {
        $failure = [ordered]@{
            schema_version = 1; passed = $false; kind = 'local_resume'
            diagnostic_source = 'process_harness'; stage = 'process_exit_without_report'
            process_id = $processId; exit_code = $exitCode; timed_out = $timedOut
            error = 'The native process ended without an application report; inspect captured logs.'
        }
        [System.IO.File]::WriteAllText($report, ($failure | ConvertTo-Json -Depth 4), $utf8)
    }
    if ($timedOut -or $null -eq $exitCode -or $exitCode -ne 0) {
        Get-Content -LiteralPath $report
        if (Test-Path -LiteralPath $stderrPath) { Get-Content -LiteralPath $stderrPath }
    }
}
