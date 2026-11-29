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
foreach ($path in @($report, $capture, $firstCapture)) {
    if (Test-Path $path) { Remove-Item -LiteralPath $path -Force }
}
$start = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
$start.UseShellExecute = $false
foreach ($argument in @('--smoke-photo', '--report', $report, '--screenshot', $capture)) {
    $start.ArgumentList.Add($argument)
}
$process = [System.Diagnostics.Process]::Start($start)
try {
    if (-not $process.WaitForExit(130000)) { throw 'Native photo carousel timed out after 130 seconds.' }
    if ($process.ExitCode -ne 0) { throw "Native photo carousel exited with code $($process.ExitCode)." }
    if (-not (Test-Path $report)) { throw 'Native photo carousel produced no report.' }
    $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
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
    if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
    $process.Dispose()
}
