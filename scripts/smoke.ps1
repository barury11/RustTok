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
}

Invoke-Smoke -Name 'ui' -Arguments @('--smoke-ui')
Invoke-Smoke -Name 'playback' -Arguments @('--smoke-test', $fixturePath)
