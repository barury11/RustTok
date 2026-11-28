param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output',
    [switch]$PublicSiteOnly,
    [switch]$TestExternalBrowser
)
$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path $Executable).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path

function Invoke-OnlineSmoke([string]$Name, [string]$Mode, [bool]$BrowserCapture) {
    $report = Join-Path $outputPath "$Name.json"
    $nativeFrame = Join-Path $outputPath "$Name.bmp"
    $browserFrame = Join-Path $outputPath "$Name-browser.png"
    $arguments = @($Mode, '--report', $report, '--screenshot', $nativeFrame)
    if ($BrowserCapture) { $arguments += @('--browser-capture', $browserFrame) }
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
    $startInfo.UseShellExecute = $false
    foreach ($argument in $arguments) { $startInfo.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::Start($startInfo)
    if (-not $process.WaitForExit(95000)) {
        Stop-Process -Id $process.Id -Force
        throw "$Name exceeded the 95-second process timeout."
    }
    $process.Refresh()
    if (Test-Path $report) { Get-Content $report }
    if ($process.ExitCode -ne 0) { throw "$Name exited with code $($process.ExitCode)." }
    if (-not (Test-Path $report)) { throw "$Name did not produce a report." }
    $result = Get-Content -Raw $report | ConvertFrom-Json
    if (-not $result.passed) { throw "$Name report indicates failure." }
    if ($result.account_features_verified) { throw 'A public/fixture smoke cannot verify account features.' }
    if (-not (Test-Path $nativeFrame)) { throw "$Name did not capture native chrome." }
    if ($BrowserCapture) {
        if (-not $result.browser_capture_completed -or -not (Test-Path $browserFrame)) {
            throw "$Name did not capture the real browser compositor."
        }
        $png = [System.IO.File]::ReadAllBytes($browserFrame)
        $signature = @(137, 80, 78, 71, 13, 10, 26, 10)
        if ($png.Length -lt 1000) { throw "$Name produced an empty browser capture." }
        for ($i = 0; $i -lt 8; $i++) {
            if ($png[$i] -ne $signature[$i]) { throw "$Name produced an invalid PNG signature." }
        }
    }
    if ($Mode -eq '--smoke-online') {
        if (-not $result.page_probe.passed -or $result.close_recreate_cycles -ne 1) {
            throw 'The real WebView2 fixture/lifecycle regression did not pass.'
        }
        if ($result.page_probe.width -lt 200 -or $result.page_probe.height -lt 200) {
            throw 'The browser content bounds were not usable.'
        }
    }
    if ($Mode -eq '--smoke-online-external' -and -not $result.system_browser_dispatched) {
        throw 'Windows did not accept the external HTTPS browser action.'
    }
}

if ($PublicSiteOnly) {
    # A network-dependent diagnostic, never a substitute for authenticated QA.
    Invoke-OnlineSmoke 'online-tiktok-public' '--smoke-online-site' $true
} else {
    Invoke-OnlineSmoke 'online-fallback' '--smoke-online-fallback' $false
    Invoke-OnlineSmoke 'online-fixture' '--smoke-online' $true
    if ($TestExternalBrowser) {
        Invoke-OnlineSmoke 'online-external' '--smoke-online-external' $false
    }
}
