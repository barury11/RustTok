param(
    [ValidateSet('x64', 'arm64')][string]$Architecture = 'x64',
    [string]$Target = 'x86_64-pc-windows-msvc',
    [switch]$NativeOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$packageName = if ($NativeOnly) { "RustTok-native-windows-$Architecture" } else { "RustTok-windows-$Architecture" }
$destination = Join-Path $root "dist/$packageName"
New-Item -ItemType Directory -Force -Path $destination | Out-Null
Copy-Item (Join-Path $root "target/$Target/release/rusttok.exe") (Join-Path $destination 'RustTok.exe')
Copy-Item (Join-Path $root 'README.md') (Join-Path $destination 'README.md')
Copy-Item (Join-Path $root 'docs') (Join-Path $destination 'docs') -Recurse -Force
Copy-Item (Join-Path $root 'fixtures') (Join-Path $destination 'fixtures') -Recurse -Force
$hash = (Get-FileHash (Join-Path $destination 'RustTok.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  RustTok.exe" | Set-Content -Encoding ascii (Join-Path $destination 'SHA256SUMS.txt')
$length = (Get-Item (Join-Path $destination 'RustTok.exe')).Length
@{ architecture = $Architecture; version = '0.2.0'; online = -not $NativeOnly; bytes = $length; sha256 = $hash } | ConvertTo-Json |
    Set-Content -Encoding utf8 (Join-Path $destination 'build-info.json')
Write-Host "Packaged $Architecture executable: $length bytes"
