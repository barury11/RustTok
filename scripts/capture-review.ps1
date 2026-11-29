param(
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path $PSScriptRoot -Parent
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path -LiteralPath $Output).Path
$sourceCommit = (& git -C $root rev-parse --verify HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $sourceCommit -notmatch '^[0-9a-f]{40}$') {
    throw 'Capture evidence needs an exact source commit.'
}
Add-Type -AssemblyName System.Drawing
$utf8 = [System.Text.UTF8Encoding]::new($false)
$captures = [System.Collections.Generic.List[object]]::new()
$missing = [System.Collections.Generic.List[string]]::new()
$remainingLogBytes = 384 * 1024
foreach ($name in @('native-captions-vtt', 'native-captions-srt', 'native-controls', 'native-thread', 'ui', 'native-resume', 'native-tiktok')) {
    $bmpPath = Join-Path $outputPath "$name.bmp"
    if (-not (Test-Path -LiteralPath $bmpPath -PathType Leaf)) {
        $missing.Add("$name.bmp")
        continue
    }
    $bmpFile = Get-Item -LiteralPath $bmpPath
    if ($bmpFile.Length -lt 54 -or $bmpFile.Length -gt 64 * 1024 * 1024) {
        throw "Unexpected capture size for $name."
    }
    $pngPath = Join-Path $outputPath "$name.png"
    $temporary = Join-Path $outputPath "$name-review-$PID.tmp.png"
    $frame = $null
    try {
        $frame = [System.Drawing.Image]::FromFile($bmpPath)
        if ($frame.Width -le 0 -or $frame.Height -le 0 -or
            $frame.Width -gt 8192 -or $frame.Height -gt 8192) {
            throw "Unexpected capture dimensions for $name."
        }
        $width = $frame.Width
        $height = $frame.Height
        # PNG is a lossless encoding of the existing GPU capture. No drawing,
        # resizing, overlays or generated content are added.
        $frame.Save($temporary, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        if ($null -ne $frame) { $frame.Dispose() }
    }
    Move-Item -LiteralPath $temporary -Destination $pngPath -Force
    $pngBytes = [System.IO.File]::ReadAllBytes($pngPath)
    $pngHash = (Get-FileHash -LiteralPath $pngPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $bmpHash = (Get-FileHash -LiteralPath $bmpPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $emit = $pngBytes.Length -le 256 * 1024 -and $pngBytes.Length -le $remainingLogBytes
    $captures.Add([ordered]@{
        source = "$name.bmp"
        source_bytes = $bmpFile.Length
        source_sha256 = $bmpHash
        png = "$name.png"
        png_bytes = $pngBytes.Length
        png_sha256 = $pngHash
        width = $width
        height = $height
        base64_in_log = $emit
        manual_visual_review_performed = $false
    })
    if ($emit) {
        # Fixed filenames, bounded output and short lines keep exact captured
        # bytes reviewable through the Actions log API without a local runner.
        $remainingLogBytes -= $pngBytes.Length
        $encoded = [Convert]::ToBase64String($pngBytes)
        Write-Host "RUSTTOK_CAPTURE_BEGIN $name.png $pngHash $($pngBytes.Length)"
        for ($offset = 0; $offset -lt $encoded.Length; $offset += 4096) {
            $count = [Math]::Min(4096, $encoded.Length - $offset)
            Write-Host ($encoded.Substring($offset, $count))
        }
        Write-Host "RUSTTOK_CAPTURE_END $name.png"
    }
}
$reports = [System.Collections.Generic.List[object]]::new()
$missingReports = [System.Collections.Generic.List[string]]::new()
foreach ($name in @('native-provider.json', 'native-photo-provider.json', 'native-photo-process.json', 'native-captions-provider.json', 'native-captions.json', 'native-controls.json', 'native-thread.json')) {
    $path = Join-Path $outputPath $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        $missingReports.Add($name)
        continue
    }
    $file = Get-Item -LiteralPath $path
    if ($file.Length -gt 96 * 1024) { throw "Diagnostic report exceeds the review log limit: $name" }
    $reportText = Get-Content -LiteralPath $path -Raw
    $null = $reportText | ConvertFrom-Json
    $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    $reports.Add([ordered]@{ name = $name; bytes = $file.Length; sha256 = $digest })
    Write-Output "RUSTTOK_REPORT_BEGIN $name"
    Write-Output $reportText
    Write-Output "RUSTTOK_REPORT_END $name"
}
$manifest = [ordered]@{
    schema_version = 1
    source_commit = $sourceCommit
    conversion = 'System.Drawing BMP to PNG; no resize or drawing'
    captures = @($captures.ToArray())
    missing_captures = @($missing.ToArray())
    reports = @($reports.ToArray())
    missing_reports = @($missingReports.ToArray())
    manual_visual_review_performed = $false
}
$manifestPath = Join-Path $outputPath 'native-captures.json'
[System.IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 6), $utf8)
Get-Content -LiteralPath $manifestPath
