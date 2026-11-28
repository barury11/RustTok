# CI dependency setup only. The application never installs software silently.
# Microsoft bootstrapper reference:
# https://github.com/MicrosoftEdge/WebView2Samples/blob/main/SampleApps/WebView2APISample/AppWindow.cpp
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This dependency setup is intended for an isolated CI runner.' }

function Get-WebViewRuntimeVersion {
    $client = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    foreach ($key in @(
        "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$client",
        "HKCU:\Software\Microsoft\EdgeUpdate\Clients\$client"
    )) {
        $installed = Get-ItemProperty -LiteralPath $key -Name pv -ErrorAction SilentlyContinue
        if ($installed -and $installed.pv -and ([version]$installed.pv -gt [version]'0.0.0.0')) {
            return $installed.pv
        }
    }
    return $null
}

$version = Get-WebViewRuntimeVersion
if ($version) { Write-Host "WebView2 Runtime already installed: $version"; return }
$installer = Join-Path $env:RUNNER_TEMP 'RustTok-WebView2Setup.exe'
Invoke-WebRequest -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $installer -TimeoutSec 90
$signature = Get-AuthenticodeSignature -FilePath $installer
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
    throw 'The WebView2 installer does not have a valid Microsoft signature.'
}
$process = Start-Process -FilePath $installer -ArgumentList '/silent', '/install' -PassThru
if (-not $process.WaitForExit(180000)) {
    Stop-Process -Id $process.Id -Force
    throw 'WebView2 dependency installation timed out.'
}
$version = Get-WebViewRuntimeVersion
if (-not $version) { throw "WebView2 Runtime unavailable after installer exit $($process.ExitCode)." }
Write-Host "Installed WebView2 Runtime: $version"

