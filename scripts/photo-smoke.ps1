param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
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
        $result.media_source_kind -ne 'native_photo' -or -not $result.photo_navigation_verified -or
        $result.photo_count -lt 2 -or $result.photo_index -ne 1 -or
        @($result.photo_indices_presented | Sort-Object -Unique).Count -lt 2 -or
        @($result.photo_pixel_fingerprints | Sort-Object -Unique).Count -lt 2) {
        throw 'The report does not prove two distinct native images and actual carousel navigation.'
    }
    if (-not (Test-Path $capture) -or -not (Test-Path $firstCapture)) {
        throw 'Native photo carousel is missing one of its two frame captures.'
    }
    Get-Content -LiteralPath $report
} finally {
    if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
    $process.Dispose()
}
