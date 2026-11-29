# Provision an audio output on the disposable GitHub Windows test VM only.
# RustTok itself uses the user's normal Windows device and never installs this.
# VB-CABLE is VB-Audio donationware: https://vb-audio.com/Cable/
# https://vb-audio.com/Services/licensing.htm
[CmdletBinding()]
param([string]$Output = './test-output')

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This provisioning script is only for disposable GitHub Actions Windows runners.'
}
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$reportPath = Join-Path (Resolve-Path $Output).Path 'audio-environment.json'
$report = [ordered]@{
    passed = $false
    stage = 'starting audio services'
    driver_installed_for_ci = $false
    driver_bundled_with_rusttok = $false
    signature_enforcement_changed = $false
    reboot_performed = $false
    package_url = $null
    package_sha256 = $null
    installer_signature = $null
    catalog_signature = $null
    installer_exit_code = $null
    before = $null
    after = $null
    error = $null
}
Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class RustTokAudioDevices {
    [DllImport("winmm.dll")]
    public static extern uint waveOutGetNumDevs();
}
'@
function Get-AudioSnapshot {
    return [ordered]@{
        wave_out_devices = [RustTokAudioDevices]::waveOutGetNumDevs()
        services = @(Get-Service -Name AudioEndpointBuilder, Audiosrv | ForEach-Object {
            [ordered]@{ name = $_.Name; status = $_.Status.ToString() }
        })
        sound_devices = @(Get-CimInstance Win32_SoundDevice | Select-Object Name, Status, ConfigManagerErrorCode)
        endpoints = @(Get-PnpDevice -Class AudioEndpoint -PresentOnly -ErrorAction SilentlyContinue |
            Select-Object FriendlyName, Status)
    }
}
function Assert-ValidSignature([string]$Path, [string]$ExpectedPublisher) {
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or $null -eq $signature.SignerCertificate) {
        throw "Invalid Authenticode signature on $([IO.Path]::GetFileName($Path)): $($signature.Status)."
    }
    $publisher = $signature.SignerCertificate.GetNameInfo(
        [Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
    if ($publisher -cne $ExpectedPublisher) {
        throw "Unexpected signer on $([IO.Path]::GetFileName($Path)): $publisher."
    }
    return [ordered]@{
        status = $signature.Status.ToString()
        publisher = $publisher
        thumbprint = $signature.SignerCertificate.Thumbprint
        sha256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}

try {
    foreach ($name in @('AudioEndpointBuilder', 'Audiosrv')) {
        Set-Service -Name $name -StartupType Automatic
        Start-Service -Name $name
        (Get-Service -Name $name).WaitForStatus('Running', [TimeSpan]::FromSeconds(20))
    }
    $report.before = Get-AudioSnapshot
    if ($report.before.wave_out_devices -eq 0) {
        $report.stage = 'verify signed CI audio driver'
        # Pinned official base package (2026-11, driver 3.5.2.0). The installer
        # and Microsoft WHQL catalog must also pass Windows trust validation.
        # No certificates, test-signing flags or code-integrity overrides are added.
        $report.package_url = 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip'
        $expectedSha = 'bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90'
        $directory = Join-Path $env:RUNNER_TEMP ('rusttok-ci-audio-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $directory | Out-Null
        $archive = Join-Path $directory 'VBCABLE_Driver_Pack46.zip'
        Invoke-WebRequest -Uri $report.package_url -OutFile $archive -TimeoutSec 60 -MaximumRedirection 2
        $report.package_sha256 = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($report.package_sha256 -cne $expectedSha) {
            throw 'The official audio test dependency changed; review it before updating the pinned SHA-256.'
        }
        $package = Join-Path $directory 'package'
        Expand-Archive -LiteralPath $archive -DestinationPath $package
        $installer = Join-Path $package 'VBCABLE_Setup_x64.exe'
        $catalog = Join-Path $package 'vbaudio_cable64_win10.cat'
        $report.installer_signature = Assert-ValidSignature $installer 'BUREL VINCENT Entrepreneur individuel'
        $report.catalog_signature = Assert-ValidSignature $catalog 'Microsoft Windows Hardware Compatibility Publisher'
        $report.stage = 'install CI audio endpoint'
        $process = Start-Process -FilePath $installer -WorkingDirectory $package -ArgumentList '-i', '-h' -PassThru
        if (-not $process.WaitForExit(60000)) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
            throw 'The signed audio installer did not finish within 60 seconds.'
        }
        $report.installer_exit_code = $process.ExitCode
        if ($process.ExitCode -ne 0) {
            throw "The signed audio installer returned $($process.ExitCode)."
        }
        $report.driver_installed_for_ci = $true
        # The vendor recommends a reboot. On a clean CI VM, first check whether
        # PnP has already started the new device; do not treat exit code alone
        # as proof. The separate MF smoke test still requires actual playback.
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ([RustTokAudioDevices]::waveOutGetNumDevs() -eq 0 -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 500
        }
    }
    $report.after = Get-AudioSnapshot
    if ($report.after.wave_out_devices -eq 0) {
        throw 'Windows still has no playback endpoint; native audio verification cannot run on this VM.'
    }
    $report.stage = 'endpoint available; native playback test still required'
    $report.passed = $true
} catch {
    $report.error = $_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $reportPath -Encoding utf8
    Get-Content -LiteralPath $reportPath
}
