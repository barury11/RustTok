param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path $Executable).Path
$fixturePath = (Resolve-Path (Join-Path $PSScriptRoot '../fixtures/smoke.mp4')).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path

function Invoke-Smoke([string]$Name, [string[]]$Arguments) {
    $report = Join-Path $outputPath "$Name.json"
    $screenshot = Join-Path $outputPath "$Name.bmp"
    $allArguments = @($Arguments) + @('--report', $report, '--screenshot', $screenshot)
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
    $startInfo.UseShellExecute = $false
    foreach ($argument in $allArguments) { $startInfo.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::Start($startInfo)
    if (-not $process.WaitForExit(45000)) {
        Stop-Process -Id $process.Id -Force
        throw "$Name smoke timed out after 45 seconds."
    }
    $process.Refresh()
    if (Test-Path $report) { Get-Content $report }
    if ($process.ExitCode -ne 0) { throw "$Name smoke exited with code $($process.ExitCode)." }
    if (-not (Test-Path $report)) { throw "$Name smoke did not write a report." }
    $result = Get-Content -Raw $report | ConvertFrom-Json
    if (-not $result.passed) { throw "$Name smoke report indicates failure." }
    if (-not (Test-Path $screenshot)) { throw "$Name smoke did not capture the rendered frame." }
    if ($Name -eq 'playback' -and $result.video_frames_transferred -lt 8) {
        throw 'Playback smoke did not transfer enough decoded video frames.'
    }
    # Regression: MF may clear the whole target, including the sidebar. Verify
    # the composed GPU capture contains the intended sidebar after video blit.
    $bmp = [System.IO.File]::ReadAllBytes($screenshot)
    $width = [BitConverter]::ToInt32($bmp, 18)
    $signedHeight = [BitConverter]::ToInt32($bmp, 22)
    $pixelStart = [BitConverter]::ToInt32($bmp, 10)
    $bits = [BitConverter]::ToInt16($bmp, 28)
    if ($width -le 10 -or [Math]::Abs($signedHeight) -le 100 -or $bits -ne 32) {
        throw 'Unexpected diagnostic BMP dimensions or pixel format.'
    }
    $row = if ($signedHeight -lt 0) { 100 } else { $signedHeight - 101 }
    $offset = $pixelStart + ($row * $width + 10) * 4
    $expectedBgr = @(26, 22, 21)
    for ($channel = 0; $channel -lt 3; $channel++) {
        if ([Math]::Abs([int]$bmp[$offset + $channel] - $expectedBgr[$channel]) -gt 1) {
            throw "$Name composition lost the sidebar background after media transfer."
        }
    }
}

Invoke-Smoke -Name 'ui' -Arguments @('--smoke-ui')
Invoke-Smoke -Name 'playback' -Arguments @('--smoke-test', $fixturePath)
